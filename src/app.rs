//! Application orchestration: Wayland lifecycle, input policy, and render pacing.

use crate::input_timing::InputTiming;
use crate::platform::apps::{AppEntry, discover as discover_apps};
use crate::platform::clipboard::{ClipboardRead, ClipboardWrite, ReadProgress};
use crate::platform::icon::{IconPixels, check_theme_changed};
use crate::platform::icon_worker::{
    Admission, DecodedIcon, IconBitmapKey, IconRequest, IconWorker, result_is_current,
};
use crate::platform::timer::{POLLERR, POLLHUP, POLLIN, POLLNVAL, POLLOUT, PollFd, TimerFd, poll};
use crate::platform::wayland::*;
use crate::platform::xkb::{KeyAction, KeyInput, KeyRepeat, Keyboard};
use crate::render::{RenderIcon, RenderScene, Renderer};
use crate::services::desktop_activation::launch as launch_app;
use crate::ui::{
    AppGrid, CornerRadii, EditAction, FontFamily, InputViewport, LauncherSearchField, LineMetrics,
    Panel, Rect, RoundedRect, Text, TextInput, nearest_text_boundary, theme, truncate_label,
};
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, c_char, c_void};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr;
use std::time::{Duration, Instant};

const WL_SEAT_CAPABILITY_POINTER: u32 = 1;
const WL_SEAT_CAPABILITY_KEYBOARD: u32 = 2;
const BTN_LEFT: u32 = 0x110;
const WL_POINTER_BUTTON_STATE_RELEASED: u32 = 0;
const WL_POINTER_BUTTON_STATE_PRESSED: u32 = 1;
const WL_KEYBOARD_KEY_STATE_PRESSED: u32 = 1;
const CLIPBOARD_LIMIT: usize = 1_048_576;
const MAX_RETIRED_CLIPBOARD_SOURCES: usize = 8;
const MAX_CLIPBOARD_WRITES: usize = 8;
const DOUBLE_CLICK_INTERVAL_MILLIS: u32 = 400;
const DOUBLE_CLICK_DISTANCE: i32 = 4;
const WL_POINTER_AXIS_VERTICAL_SCROLL: u32 = 0;
const ICON_THEME_POLL_INTERVAL: Duration = Duration::from_secs(60);
const ICON_PREFETCH_ROWS: usize = 1;

fn prioritized_icon_indices(grid: AppGrid, count: usize) -> Vec<usize> {
    let visible = grid.visible_range(count);
    let prefetch_end = visible
        .end
        .saturating_add(grid.columns.saturating_mul(ICON_PREFETCH_ROWS))
        .min(count);
    let mut indices = Vec::with_capacity(prefetch_end.saturating_sub(visible.start));
    indices.extend(visible.start..prefetch_end);
    indices
}

fn icon_bitmap_key(app: &AppEntry, icon_name: &str, dimension: u32) -> IconBitmapKey {
    IconBitmapKey {
        desktop_entry: app.id.clone(),
        icon_name: icon_name.into(),
        width: dimension,
        height: dimension,
    }
}

fn should_submit_icon_request(
    key: &IconBitmapKey,
    pixels: &HashMap<IconBitmapKey, IconPixels>,
    failures: &HashSet<IconBitmapKey>,
    pending: &HashMap<IconBitmapKey, u64>,
) -> bool {
    !pixels.contains_key(key) && !failures.contains(key) && !pending.contains_key(key)
}

struct ClipboardOffer {
    proxy: *mut wl_data_offer,
    utf8: bool,
    plain: bool,
}

struct ClipboardSource {
    proxy: *mut wl_data_source,
    text: Vec<u8>,
}

fn preferred_clipboard_mime(offer: &ClipboardOffer) -> Option<&'static CStr> {
    if offer.utf8 {
        Some(c"text/plain;charset=utf-8")
    } else if offer.plain {
        Some(c"text/plain")
    } else {
        None
    }
}

struct Output {
    name: u32,
    proxy: *mut wl_output,
    scale: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyboardCapabilityTransition {
    Acquire,
    Release,
    Unchanged,
}

fn keyboard_capability_transition(
    has_keyboard: bool,
    capabilities: u32,
) -> KeyboardCapabilityTransition {
    match (
        has_keyboard,
        capabilities & WL_SEAT_CAPABILITY_KEYBOARD != 0,
    ) {
        (false, true) => KeyboardCapabilityTransition::Acquire,
        (true, false) => KeyboardCapabilityTransition::Release,
        _ => KeyboardCapabilityTransition::Unchanged,
    }
}

fn keyboard_press_targets_app_surface(
    keyboard_focused: bool,
    focused_surface: *mut wl_surface,
    app_surface: *mut wl_surface,
) -> bool {
    keyboard_focused && !app_surface.is_null() && focused_surface == app_surface
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PointerPressTarget {
    Dismiss,
    Editor,
    Ignore,
}

fn pointer_press_target(
    in_panel: bool,
    input: LauncherSearchField,
    pointer_x: f32,
    pointer_y: f32,
) -> PointerPressTarget {
    if !in_panel {
        PointerPressTarget::Dismiss
    } else if input.bounds.contains(pointer_x, pointer_y) {
        PointerPressTarget::Editor
    } else {
        PointerPressTarget::Ignore
    }
}

#[derive(Debug, Default)]
struct PointerDrag {
    active: bool,
}

#[derive(Debug, Clone, Copy)]
struct PointerClick {
    time_millis: u32,
    x: i32,
    y: i32,
    count: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectionSerial {
    Keyboard(u32),
    Pointer(u32),
}

impl SelectionSerial {
    fn value(self) -> u32 {
        match self {
            Self::Keyboard(serial) | Self::Pointer(serial) => serial,
        }
    }
}

fn next_click_count(previous: Option<PointerClick>, time_millis: u32, x: i32, y: i32) -> u8 {
    let Some(previous) = previous else {
        return 1;
    };
    let nearby = time_millis.wrapping_sub(previous.time_millis) <= DOUBLE_CLICK_INTERVAL_MILLIS
        && x.saturating_sub(previous.x).unsigned_abs() <= DOUBLE_CLICK_DISTANCE as u32
        && y.saturating_sub(previous.y).unsigned_abs() <= DOUBLE_CLICK_DISTANCE as u32;
    if nearby && previous.count < 3 {
        previous.count + 1
    } else {
        1
    }
}

#[derive(Clone, Copy)]
enum GridDirection {
    Left,
    Right,
    Up,
    Down,
}

fn move_grid_selection(
    selected: usize,
    count: usize,
    columns: usize,
    direction: GridDirection,
) -> Option<usize> {
    if selected >= count || columns == 0 {
        return None;
    }
    match direction {
        GridDirection::Left if selected > 0 => Some(selected - 1),
        GridDirection::Right if selected + 1 < count => Some(selected + 1),
        GridDirection::Up if selected >= columns => Some(selected - columns),
        GridDirection::Down if selected + columns < count => Some(selected + columns),
        GridDirection::Up => (selected > 0).then_some(0),
        GridDirection::Down => (selected + 1 < count).then_some(count - 1),
        _ => None,
    }
}

impl PointerDrag {
    fn begin(&mut self) {
        self.active = true;
    }

    fn motion_boundary(&self, boundary: Option<usize>) -> Option<usize> {
        self.active.then_some(boundary).flatten()
    }

    fn end(&mut self) {
        self.active = false;
    }
}

/// Maps a logical pointer x-coordinate into a UTF-8 scalar boundary using the
/// physical-pixel geometry and advances that are used for rendering.
fn pointer_text_boundary_for(
    text: &str,
    logical_pointer_x: f32,
    input: LauncherSearchField,
    scale: f32,
    metrics: LineMetrics,
    caret_offset: f32,
    advances: &[f32],
) -> usize {
    let viewport = input.scaled(scale).input_layout().viewport(metrics);
    let caret_width = InputViewport::caret_width(theme::INPUT_TEXT_SIZE * scale);
    let scroll = viewport.scroll_offset(caret_offset, caret_width);
    let pointer_x = (logical_pointer_x * scale).clamp(
        viewport.clip_bounds.x,
        viewport.clip_bounds.x + viewport.clip_bounds.width,
    );
    let x = pointer_x - viewport.clip_bounds.x + scroll;
    let mut advances = advances.iter().copied();
    nearest_text_boundary(text, x, |_| advances.next().unwrap_or(0.0))
}

pub struct App {
    display: *mut wl_display,
    registry: *mut wl_registry,
    compositor: *mut wl_compositor,
    compositor_name: Option<u32>,
    compositor_version: u32,
    layer_shell: *mut zwlr_layer_shell_v1,
    layer_shell_name: Option<u32>,
    layer_shell_version: u32,
    layer: *mut zwlr_layer_surface_v1,
    surface: *mut wl_surface,
    seat: *mut wl_seat,
    seat_name: Option<u32>,
    pointer: *mut wl_pointer,
    pointer_enter_serial: Option<u32>,
    cursor_shape_manager: *mut wp_cursor_shape_manager_v1,
    cursor_shape_manager_name: Option<u32>,
    cursor_shape_device: *mut wp_cursor_shape_device_v1,
    keyboard: *mut wl_keyboard,
    keyboard_state: Option<Keyboard>,
    keyboard_repeat: Option<KeyRepeat>,
    keyboard_focused: bool,
    keyboard_focus_surface: *mut wl_surface,
    selection_serial: Option<SelectionSerial>,
    data_device_manager: *mut wl_data_device_manager,
    data_device_manager_name: Option<u32>,
    data_device: *mut wl_data_device,
    clipboard_source: Option<ClipboardSource>,
    retired_clipboard_sources: Vec<ClipboardSource>,
    clipboard_offers: Vec<ClipboardOffer>,
    selection_offer: *mut wl_data_offer,
    drag_offer: *mut wl_data_offer,
    clipboard_read: Option<ClipboardRead>,
    clipboard_writes: Vec<ClipboardWrite>,
    timer: Option<TimerFd>,
    input_timing: InputTiming,
    clock_started: Instant,
    next_icon_theme_check: Duration,
    outputs: Vec<Output>,
    entered_outputs: Vec<u32>,
    buffer_scale: i32,
    frame_callback: *mut wl_callback,
    frame_ready: bool,
    dirty: bool,
    renderer: Option<Renderer>,
    panel: Panel,
    query: TextInput,
    apps: Vec<AppEntry>,
    selected_app: usize,
    hovered_app: Option<usize>,
    app_scroll_rows: usize,
    icon_worker: Option<IconWorker>,
    icon_cache_generation: u64,
    visible_icon_sources: HashSet<IconBitmapKey>,
    icon_pixels: HashMap<IconBitmapKey, IconPixels>,
    icon_failures: HashSet<IconBitmapKey>,
    pending_icon_requests: HashMap<IconBitmapKey, u64>,
    width: i32,
    height: i32,
    pointer_x: i32,
    pointer_y: i32,
    previous_pointer_click: Option<PointerClick>,
    pointer_drag: PointerDrag,
    running: bool,
    failure: Option<String>,
}

impl App {
    pub fn run() -> Result<(), String> {
        let mut app = Self::new();
        // SAFETY: `app` stays pinned on this stack for the complete dispatch loop;
        // Wayland callbacks receive only this pointer and run on this thread.
        unsafe {
            app.display = wl_display_connect(ptr::null());
            if app.display.is_null() {
                return Err("unable to connect to the Wayland compositor".into());
            }
            app.timer = Some(TimerFd::new()?);
            app.registry = display_get_registry(app.display);
            if app.registry.is_null() {
                return Err("unable to create the Wayland registry".into());
            }
            add_listener(
                app.registry.cast(),
                &REGISTRY_LISTENER,
                (&mut app as *mut Self).cast(),
            )?;
            if wl_display_roundtrip(app.display) < 0 || !app.running {
                return Err(app
                    .failure
                    .take()
                    .unwrap_or_else(|| "Wayland interface discovery failed".into()));
            }
            if app.compositor.is_null()
                || app.compositor_version < 3
                || app.layer_shell.is_null()
                || app.seat.is_null()
            {
                return Err(
                    "the compositor does not offer wl_compositor v3, wlr-layer-shell, or wl_seat"
                        .into(),
                );
            }
            app.apps = discover_apps();
            app.icon_worker = Some(IconWorker::new()?);

            app.surface = compositor_create_surface(app.compositor);
            app.layer =
                layer_shell_get_surface(app.layer_shell, app.surface, app.layer_shell_version);
            if app.surface.is_null() || app.layer.is_null() {
                return Err("unable to create the layer-shell surface".into());
            }
            add_listener(
                app.surface.cast(),
                &SURFACE_LISTENER,
                (&mut app as *mut Self).cast(),
            )?;
            layer_set_size(app.layer, 0, 0);
            layer_set_anchor(app.layer, 1 | 2 | 4 | 8);
            // Center against the physical output rather than the usable area below a bar.
            layer_set_exclusive_zone(app.layer, -1);
            layer_set_keyboard_interactivity(app.layer, 1);
            add_listener(
                app.layer.cast(),
                &LAYER_LISTENER,
                (&mut app as *mut Self).cast(),
            )?;
            app.apply_buffer_scale();
            surface_commit(app.surface);
            app.event_loop();
        }
        app.shutdown_icon_worker();
        app.failure.take().map_or(Ok(()), Err)
    }

    fn new() -> Self {
        Self {
            display: ptr::null_mut(),
            registry: ptr::null_mut(),
            compositor: ptr::null_mut(),
            compositor_name: None,
            compositor_version: 0,
            layer_shell: ptr::null_mut(),
            layer_shell_name: None,
            layer_shell_version: 0,
            layer: ptr::null_mut(),
            surface: ptr::null_mut(),
            seat: ptr::null_mut(),
            seat_name: None,
            pointer: ptr::null_mut(),
            pointer_enter_serial: None,
            cursor_shape_manager: ptr::null_mut(),
            cursor_shape_manager_name: None,
            cursor_shape_device: ptr::null_mut(),
            keyboard: ptr::null_mut(),
            keyboard_state: None,
            keyboard_repeat: None,
            keyboard_focused: false,
            keyboard_focus_surface: ptr::null_mut(),
            selection_serial: None,
            data_device_manager: ptr::null_mut(),
            data_device_manager_name: None,
            data_device: ptr::null_mut(),
            clipboard_source: None,
            retired_clipboard_sources: Vec::new(),
            clipboard_offers: Vec::new(),
            selection_offer: ptr::null_mut(),
            drag_offer: ptr::null_mut(),
            clipboard_read: None,
            clipboard_writes: Vec::new(),
            timer: None,
            input_timing: InputTiming::default(),
            clock_started: Instant::now(),
            next_icon_theme_check: ICON_THEME_POLL_INTERVAL,
            outputs: Vec::new(),
            entered_outputs: Vec::new(),
            buffer_scale: 1,
            frame_callback: ptr::null_mut(),
            frame_ready: true,
            dirty: false,
            renderer: None,
            panel: Panel::launcher(),
            query: TextInput::default(),
            apps: Vec::new(),
            selected_app: 0,
            hovered_app: None,
            app_scroll_rows: 0,
            icon_worker: None,
            icon_cache_generation: 0,
            visible_icon_sources: HashSet::new(),
            icon_pixels: HashMap::new(),
            icon_failures: HashSet::new(),
            pending_icon_requests: HashMap::new(),
            width: 0,
            height: 0,
            pointer_x: -1,
            pointer_y: -1,
            previous_pointer_click: None,
            pointer_drag: PointerDrag::default(),
            running: true,
            failure: None,
        }
    }

    fn fail(&mut self, message: impl Into<String>) {
        let message = message.into();
        if self.failure.is_none() {
            eprintln!("wayface: {message}");
            self.failure = Some(message);
        }
        self.running = false;
        self.input_timing.stop_repeat();
        if let Some(timer) = &self.timer {
            let _ = timer.disarm();
        }
    }

    fn now(&self) -> Duration {
        self.clock_started.elapsed()
    }

    fn update_timer(&mut self) {
        let Some(timer) = &self.timer else {
            return;
        };
        let deadline = self
            .input_timing
            .next_deadline()
            .map_or(self.next_icon_theme_check, |input| {
                input.min(self.next_icon_theme_check)
            });
        let delay = deadline.saturating_sub(self.now());
        let result = timer.arm_after(if delay.is_zero() {
            Duration::from_nanos(1)
        } else {
            delay
        });
        if let Err(error) = result {
            self.fail(error);
        }
    }

    unsafe fn ensure_seat_features(&mut self, data: *mut c_void) {
        if !self.seat.is_null() && !self.data_device_manager.is_null() && self.data_device.is_null()
        {
            self.data_device =
                unsafe { data_device_manager_get_data_device(self.data_device_manager, self.seat) };
            if self.data_device.is_null()
                || unsafe { add_listener(self.data_device.cast(), &DATA_DEVICE_LISTENER, data) }
                    .is_err()
            {
                self.fail("unable to register the wl_data_device listener");
            }
        }
        if !self.pointer.is_null()
            && !self.cursor_shape_manager.is_null()
            && self.cursor_shape_device.is_null()
        {
            self.cursor_shape_device = unsafe {
                cursor_shape_manager_get_pointer(self.cursor_shape_manager, self.pointer)
            };
            if self.cursor_shape_device.is_null() {
                // Cursor shape is an optional cosmetic feature; keep pointer input usable.
                unsafe { proxy_destroy(self.cursor_shape_manager.cast()) };
                self.cursor_shape_manager = ptr::null_mut();
                self.cursor_shape_manager_name = None;
            } else {
                unsafe { self.set_default_pointer_cursor() };
            }
        }
    }

    unsafe fn set_default_pointer_cursor(&self) {
        let Some(serial) = self.pointer_enter_serial else {
            return;
        };
        if !self.cursor_shape_device.is_null() {
            unsafe { cursor_shape_device_set_default(self.cursor_shape_device, serial) };
        }
    }

    unsafe fn destroy_clipboard(&mut self) {
        self.clipboard_read = None;
        self.clipboard_writes.clear();
        if let Some(source) = self.clipboard_source.take() {
            unsafe { proxy_destroy(source.proxy.cast()) };
        }
        for source in self.retired_clipboard_sources.drain(..) {
            unsafe { proxy_destroy(source.proxy.cast()) };
        }
        unsafe { proxy_destroy(self.data_device.cast()) };
        for offer in self.clipboard_offers.drain(..) {
            unsafe { proxy_destroy(offer.proxy.cast()) };
        }
        self.data_device = ptr::null_mut();
        self.selection_offer = ptr::null_mut();
        self.drag_offer = ptr::null_mut();
        self.selection_serial = None;
    }

    fn clipboard_offer_mut(&mut self, proxy: *mut wl_data_offer) -> Option<&mut ClipboardOffer> {
        self.clipboard_offers
            .iter_mut()
            .find(|offer| offer.proxy == proxy)
    }

    fn clipboard_source_text(&self, proxy: *mut wl_data_source) -> Option<&[u8]> {
        self.clipboard_source
            .iter()
            .chain(self.retired_clipboard_sources.iter())
            .find(|source| source.proxy == proxy)
            .map(|source| source.text.as_slice())
    }

    fn replace_clipboard_source(&mut self, source: ClipboardSource) {
        if let Some(previous) = self.clipboard_source.replace(source) {
            self.retired_clipboard_sources.push(previous);
        }
    }

    fn take_clipboard_source(&mut self, proxy: *mut wl_data_source) -> Option<ClipboardSource> {
        if self
            .clipboard_source
            .as_ref()
            .is_some_and(|source| source.proxy == proxy)
        {
            return self.clipboard_source.take();
        }
        self.retired_clipboard_sources
            .iter()
            .position(|source| source.proxy == proxy)
            .map(|index| self.retired_clipboard_sources.swap_remove(index))
    }

    fn enqueue_clipboard_write(&mut self, write: ClipboardWrite) -> bool {
        if self.clipboard_writes.len() >= MAX_CLIPBOARD_WRITES {
            return false;
        }
        self.clipboard_writes.push(write);
        true
    }

    fn begin_paste(&mut self) {
        if self.clipboard_read.is_some() || self.selection_offer.is_null() {
            return;
        }
        let Some(mime) = self
            .clipboard_offer_mut(self.selection_offer)
            .and_then(|offer| preferred_clipboard_mime(offer))
        else {
            return;
        };
        let Ok((read, write)) = ClipboardRead::new(CLIPBOARD_LIMIT) else {
            return;
        };
        // SAFETY: `selection_offer` is live and Wayland duplicates the supplied write descriptor.
        unsafe { data_offer_receive(self.selection_offer, mime.as_ptr(), write.as_raw_fd()) };
        drop(write);
        self.clipboard_read = Some(read);
    }

    fn finish_clipboard_read(&mut self) {
        let Some(read) = self.clipboard_read.as_mut() else {
            return;
        };
        match read.consume() {
            ReadProgress::Pending => {}
            ReadProgress::Complete(bytes) => {
                self.clipboard_read = None;
                if let Ok(text) = String::from_utf8(bytes)
                    && self.apply_key_input(KeyInput::Text(text), true)
                {
                    self.mark_dirty();
                }
            }
            ReadProgress::TooLarge | ReadProgress::Failed => self.clipboard_read = None,
        }
    }

    fn update_visible_icon_sources(&mut self, sources: HashSet<IconBitmapKey>) {
        self.visible_icon_sources = sources;
    }

    fn invalidate_icon_cache(&mut self) {
        self.icon_cache_generation = self.icon_cache_generation.saturating_add(1);
        self.icon_pixels.clear();
        self.icon_failures.clear();
        self.pending_icon_requests.clear();
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.invalidate_icon_cache();
        }
    }

    fn submit_icon_jobs(&mut self, sources: &[IconBitmapKey]) {
        let Some(worker) = &self.icon_worker else {
            return;
        };
        for key in sources {
            if should_submit_icon_request(
                key,
                &self.icon_pixels,
                &self.icon_failures,
                &self.pending_icon_requests,
            ) {
                self.pending_icon_requests
                    .insert(key.clone(), self.icon_cache_generation);
                let request = IconRequest {
                    key: key.clone(),
                    generation: self.icon_cache_generation,
                };
                if !matches!(worker.submit(request), Admission::Accepted) {
                    self.pending_icon_requests.remove(key);
                }
            }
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
            self.mark_dirty();
        }
    }

    fn apply_icon_result(&mut self, result: DecodedIcon) -> bool {
        if self.pending_icon_requests.get(&result.request.key) == Some(&result.request.generation) {
            self.pending_icon_requests.remove(&result.request.key);
        }
        if !result_is_current(&result.request, self.icon_cache_generation) {
            return false;
        }
        match result.pixels {
            Ok(pixels) => {
                self.icon_pixels.insert(result.request.key, pixels);
                true
            }
            Err(_) => {
                self.icon_failures.insert(result.request.key);
                true
            }
        }
    }

    fn shutdown_icon_worker(&mut self) {
        if let Some(mut worker) = self.icon_worker.take() {
            worker.shutdown();
        }
    }

    unsafe fn event_loop(&mut self) {
        while self.running {
            loop {
                if unsafe { wl_display_dispatch_pending(self.display) } < 0 {
                    self.fail(
                        "lost the connection to the Wayland compositor while dispatching events",
                    );
                    break;
                }
                if unsafe { wl_display_prepare_read(self.display) } == 0 {
                    break;
                }
            }
            if !self.running {
                break;
            }
            self.update_timer();
            if !self.running {
                // SAFETY: prepare_read succeeded above, so this cancels its outstanding read intent.
                unsafe { wl_display_cancel_read(self.display) };
                break;
            }

            let flush_blocked = unsafe { wl_display_flush(self.display) } < 0;
            if flush_blocked && std::io::Error::last_os_error().raw_os_error() != Some(11) {
                // SAFETY: prepare_read succeeded above, so this cancels its outstanding read intent.
                unsafe { wl_display_cancel_read(self.display) };
                self.fail("lost the connection to the Wayland compositor while flushing requests");
                break;
            }
            let Some(timer) = &self.timer else {
                // SAFETY: prepare_read succeeded above, so this cancels its outstanding read intent.
                unsafe { wl_display_cancel_read(self.display) };
                self.fail("input timer is unavailable");
                break;
            };
            let clipboard_read_fd = self.clipboard_read.as_ref().map(ClipboardRead::fd);
            let clipboard_write_fds: Vec<_> = self
                .clipboard_writes
                .iter()
                .map(ClipboardWrite::fd)
                .collect();
            let mut fds = vec![
                PollFd {
                    fd: unsafe { wl_display_get_fd(self.display) },
                    events: POLLIN | if flush_blocked { POLLOUT } else { 0 },
                    revents: 0,
                },
                PollFd {
                    fd: timer.fd(),
                    events: POLLIN,
                    revents: 0,
                },
            ];
            let icon_worker_index = self.icon_worker.as_ref().map(|worker| {
                let index = fds.len();
                fds.push(PollFd {
                    fd: worker.fd(),
                    events: POLLIN,
                    revents: 0,
                });
                index
            });
            let clipboard_read_index = clipboard_read_fd.map(|fd| {
                let index = fds.len();
                fds.push(PollFd {
                    fd,
                    events: POLLIN,
                    revents: 0,
                });
                index
            });
            let clipboard_write_indices: Vec<_> = clipboard_write_fds
                .iter()
                .map(|fd| {
                    let index = fds.len();
                    fds.push(PollFd {
                        fd: *fd,
                        events: POLLOUT,
                        revents: 0,
                    });
                    index
                })
                .collect();
            // SAFETY: `fds` is a valid mutable array for the duration of this blocking call.
            let poll_result = unsafe { poll(fds.as_mut_ptr(), fds.len(), -1) };
            if poll_result < 0 {
                // SAFETY: prepare_read succeeded above, so this cancels its outstanding read intent.
                unsafe { wl_display_cancel_read(self.display) };
                if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                    self.fail("unable to poll Wayland and input timer file descriptors");
                }
                continue;
            }
            if fds[0].revents & (POLLERR | POLLHUP | POLLNVAL) != 0 {
                // SAFETY: prepare_read succeeded above, so this cancels its outstanding read intent.
                unsafe { wl_display_cancel_read(self.display) };
                self.fail("lost the connection to the Wayland compositor");
                continue;
            }
            if fds[1].revents & (POLLERR | POLLHUP | POLLNVAL) != 0 {
                // SAFETY: prepare_read succeeded above, so this cancels its outstanding read intent.
                unsafe { wl_display_cancel_read(self.display) };
                self.fail("input timer became unavailable");
                continue;
            }
            if fds[0].revents & POLLIN != 0 {
                if unsafe { wl_display_read_events(self.display) } < 0 {
                    self.fail("lost the connection to the Wayland compositor while reading events");
                    continue;
                }
                if unsafe { wl_display_dispatch_pending(self.display) } < 0 {
                    self.fail(
                        "lost the connection to the Wayland compositor while dispatching events",
                    );
                    continue;
                }
            } else {
                // SAFETY: prepare_read succeeded above and poll did not report readable Wayland data.
                unsafe { wl_display_cancel_read(self.display) };
            }
            if self.running && fds[1].revents & POLLIN != 0 {
                if let Err(error) = timer.consume() {
                    self.fail(error);
                    continue;
                }
                let effects = self.input_timing.on_timer(self.now());
                if let Some(input) = effects.repeat {
                    self.apply_key_input(input, false);
                }
                if effects.caret_visibility_changed {
                    self.mark_dirty();
                }
                if self.now() >= self.next_icon_theme_check {
                    self.next_icon_theme_check = self.now() + ICON_THEME_POLL_INTERVAL;
                    if check_theme_changed() {
                        self.invalidate_icon_cache();
                        self.mark_dirty();
                    }
                }
            }
            if self.running
                && let Some(index) = icon_worker_index
                && fds[index].revents & (POLLIN | POLLERR | POLLHUP | POLLNVAL) != 0
            {
                if fds[index].revents & (POLLERR | POLLHUP | POLLNVAL) != 0 {
                    self.fail("icon worker eventfd became unavailable");
                } else {
                    self.drain_icon_results();
                }
            }
            if self.running
                && let Some(index) = clipboard_read_index
                && fds[index].revents & (POLLIN | POLLERR | POLLHUP | POLLNVAL) != 0
            {
                self.finish_clipboard_read();
            }
            if self.running {
                for (write_index, poll_index) in
                    clipboard_write_indices.into_iter().enumerate().rev()
                {
                    let ready =
                        fds[poll_index].revents & (POLLOUT | POLLERR | POLLHUP | POLLNVAL) != 0;
                    let completed = ready
                        && self
                            .clipboard_writes
                            .get_mut(write_index)
                            .is_some_and(|write| {
                                write.fd() == clipboard_write_fds[write_index] && write.consume()
                            });
                    if completed {
                        self.clipboard_writes.swap_remove(write_index);
                    }
                }
            }
        }
    }

    unsafe fn configure(&mut self, serial: u32, width: u32, height: u32) {
        // SAFETY: The configure event authorizes acknowledging this serial on the live layer surface.
        unsafe { layer_ack_configure(self.layer, serial) };
        if let Err(error) = self.apply_configure(width, height) {
            self.fail(error);
            return;
        }
        self.try_render();
    }

    fn apply_configure(&mut self, width: u32, height: u32) -> Result<(), &'static str> {
        let width = i32::try_from(width)
            .map_err(|_| "layer configure width exceeds the supported i32 range")?;
        let height = i32::try_from(height)
            .map_err(|_| "layer configure height exceeds the supported i32 range")?;
        self.width = width;
        self.height = height;
        self.dirty = true;
        Ok(())
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
        self.try_render();
    }

    fn try_render(&mut self) {
        if !self.running || !self.dirty || !self.frame_ready || self.width <= 0 || self.height <= 0
        {
            return;
        }
        if self.renderer.is_none() {
            // SAFETY: Display and surface are live until teardown; Renderer owns only EGL resources.
            match unsafe { Renderer::new(self.display, self.surface) } {
                Ok(renderer) => self.renderer = Some(renderer),
                Err(error) => {
                    self.fail(format!("EGL initialization failed: {error}"));
                    return;
                }
            }
        }

        let Some(physical_width) = self.width.checked_mul(self.buffer_scale) else {
            self.fail("buffer width overflows while applying the output scale");
            return;
        };
        let Some(physical_height) = self.height.checked_mul(self.buffer_scale) else {
            self.fail("buffer height overflows while applying the output scale");
            return;
        };

        // Request the callback before eglSwapBuffers commits this frame. Exactly one callback is kept.
        // SAFETY: The surface is live and the callback proxy is retained until `frame_done`.
        let callback = unsafe { surface_frame(self.surface) };
        if callback.is_null() {
            self.fail("unable to request a Wayland frame callback");
            return;
        }
        // SAFETY: Callback and app pointers stay valid through the dispatch loop.
        if let Err(error) =
            unsafe { add_listener(callback.cast(), &FRAME_LISTENER, (self as *mut Self).cast()) }
        {
            // SAFETY: The callback was just allocated and has no future use after listener setup failed.
            unsafe { proxy_destroy(callback.cast()) };
            self.fail(error);
            return;
        }
        self.frame_callback = callback;
        self.frame_ready = false;
        let logical_panel = self.panel.rounded_rect(self.width, self.height);
        let logical_search_input = self.panel.search_input(self.width, self.height);
        let logical_grid = self.app_grid();
        let apps = self.visible_apps();
        let rendered_apps: Vec<_> = logical_grid
            .visible_range(apps.len())
            .map(|index| {
                (
                    index,
                    apps[index].id.clone(),
                    apps[index].name.clone(),
                    apps[index].icon.clone(),
                    logical_grid.tile(
                        index,
                        index == self.selected_app,
                        self.hovered_app == Some(index),
                    ),
                )
            })
            .collect();
        let mut physical_shapes = vec![
            logical_panel.scaled(self.buffer_scale as f32),
            logical_search_input
                .rounded_rect()
                .scaled(self.buffer_scale as f32),
        ];
        physical_shapes.extend(
            rendered_apps
                .iter()
                .map(|(_, _, _, _, tile)| tile.scaled(self.buffer_scale as f32)),
        );
        let buffer_scale = self.buffer_scale;
        let scale = buffer_scale as f32;
        let physical_icon_size = theme::APP_CARD_ICON_SIZE * scale;
        let icon_dimension = physical_icon_size.round() as u32;
        let visible_range = logical_grid.visible_range(apps.len());
        let mut visible_icon_sources = HashSet::new();
        let mut icon_request_sources = Vec::new();
        let mut requested_icon_sources = HashSet::new();
        for index in prioritized_icon_indices(logical_grid, apps.len()) {
            let Some(icon_name) = apps[index].icon.as_deref() else {
                continue;
            };
            let key = icon_bitmap_key(apps[index], icon_name, icon_dimension);
            if visible_range.contains(&index) {
                visible_icon_sources.insert(key.clone());
            }
            if requested_icon_sources.insert(key.clone()) {
                icon_request_sources.push(key);
            }
        }
        self.update_visible_icon_sources(visible_icon_sources);
        self.submit_icon_jobs(&icon_request_sources);
        let physical_label_size = theme::APP_CARD_LABEL_SIZE * scale;
        let label_pixel_size = physical_label_size.round().max(1.0) as u32;
        let physical_label_metrics = match self.renderer.as_mut() {
            Some(renderer) => match renderer.line_metrics(FontFamily::SystemUi, label_pixel_size) {
                Ok(metrics) => metrics,
                Err(error) => {
                    self.fail(format!("app label line measurement failed: {error}"));
                    return;
                }
            },
            None => {
                self.fail("the renderer could not be initialized");
                return;
            }
        };
        let label_metrics = LineMetrics {
            ascender: physical_label_metrics.ascender / scale,
            descender: physical_label_metrics.descender / scale,
            line_height: physical_label_metrics.line_height / scale,
        };
        let physical_icons: Vec<_> = rendered_apps
            .iter()
            .map(|(index, desktop_entry, _, icon_name, _)| {
                let content = logical_grid.card_content(*index, label_metrics);
                let bounds = Rect::new(
                    content.icon_bounds.x * scale,
                    content.icon_bounds.y * scale,
                    physical_icon_size,
                    physical_icon_size,
                );
                let bitmap = icon_name.as_ref().and_then(|icon_name| {
                    self.visible_icon_sources.iter().find(|identity| {
                        identity.desktop_entry == *desktop_entry && identity.icon_name == *icon_name
                    })
                });
                RenderIcon {
                    bitmap,
                    pixels: bitmap.and_then(|bitmap| self.icon_pixels.get(bitmap)),
                    bounds,
                    fallback: Text::new(
                        "\u{f1b2}",
                        FontFamily::SymbolsNerd,
                        (bounds.x + 13.0 * scale, bounds.y + 39.0 * scale),
                        28.0 * scale,
                        theme::INPUT_TEXT,
                    ),
                }
            })
            .collect();
        let Some(renderer) = self.renderer.as_mut() else {
            self.fail("the renderer could not be initialized");
            return;
        };
        let physical_text_size = theme::INPUT_TEXT_SIZE * scale;
        let pixel_size = physical_text_size.round().max(1.0) as u32;
        let line_metrics = match renderer.line_metrics(FontFamily::SystemUi, pixel_size) {
            Ok(metrics) => metrics,
            Err(error) => {
                self.fail(format!("font line measurement failed: {error}"));
                return;
            }
        };
        let physical_viewport = logical_search_input
            .scaled(scale)
            .input_layout()
            .viewport(line_metrics);
        let physical_template = Text::new(
            "",
            FontFamily::SystemUi,
            (
                physical_viewport.clip_bounds.x,
                physical_viewport.baseline_y,
            ),
            physical_text_size,
            theme::INPUT_TEXT,
        );
        let mut app_labels = Vec::with_capacity(rendered_apps.len());
        for (index, _, name, _, _) in &rendered_apps {
            let content = logical_grid.card_content(*index, label_metrics);
            let label =
                match truncate_label(name, content.label_bounds.width * scale, |candidate| {
                    renderer.measure_text(Text::new(
                        candidate,
                        FontFamily::SystemUi,
                        (0.0, 0.0),
                        physical_label_size,
                        theme::INPUT_TEXT,
                    ))
                }) {
                    Ok(label) => label,
                    Err(error) => {
                        self.fail(format!("app label measurement failed: {error}"));
                        return;
                    }
                };
            let label_width = match renderer.measure_text(Text::new(
                &label,
                FontFamily::SystemUi,
                (0.0, 0.0),
                physical_label_size,
                theme::INPUT_TEXT,
            )) {
                Ok(width) => width,
                Err(error) => {
                    self.fail(format!("app label measurement failed: {error}"));
                    return;
                }
            };
            app_labels.push((label, label_width));
        }
        let mut physical_text = vec![Text::new(
            "\u{f002}",
            FontFamily::SymbolsNerd,
            (
                (logical_search_input.bounds.x + theme::INPUT_ICON_INSET) * scale,
                physical_viewport.baseline_y,
            ),
            theme::INPUT_ICON_SIZE * scale,
            theme::INPUT_BORDER,
        )];
        for ((index, _, _, _, _), (label, label_width)) in rendered_apps.iter().zip(&app_labels) {
            let content = logical_grid.card_content(*index, label_metrics);
            physical_text.push(Text::new(
                label,
                FontFamily::SystemUi,
                (
                    content.label_bounds.x * scale
                        + (content.label_bounds.width * scale - label_width) * 0.5,
                    content.label_baseline_y * scale,
                ),
                physical_label_size,
                theme::INPUT_TEXT,
            ));
        }
        let query_text = self.query.text();
        let query_cursor = self.query.cursor();
        let query_selection = self.query.selection();
        let (underlays, mut caret, scroll) = match Self::editor_overlays(
            query_text,
            query_cursor,
            query_selection,
            renderer,
            physical_viewport,
            physical_template,
        ) {
            Ok(overlays) => overlays,
            Err(error) => {
                self.fail(format!("text measurement failed: {error}"));
                return;
            }
        };
        let mut rendered_query = physical_template;
        rendered_query.baseline.0 -= scroll;
        let mut clipped_text = Vec::with_capacity(1);
        if query_text.is_empty() {
            clipped_text.push(Text::new(
                "Search Apps",
                rendered_query.family,
                rendered_query.baseline,
                rendered_query.size,
                theme::INPUT_PLACEHOLDER,
            ));
        } else {
            clipped_text.push(Text::new(
                query_text,
                rendered_query.family,
                rendered_query.baseline,
                rendered_query.size,
                rendered_query.color,
            ));
        }
        if !self.input_timing.caret_is_visible() {
            caret.clear();
        }
        let result = unsafe {
            renderer.render(
                self.surface,
                physical_width,
                physical_height,
                RenderScene {
                    shapes: &physical_shapes,
                    text: &physical_text,
                    icons: &physical_icons,
                    editor_clip: Some(physical_viewport.clip_bounds),
                    underlays: &underlays,
                    clipped_text: &clipped_text,
                    overlays: &caret,
                },
            )
        };
        if let Err(error) = result {
            self.fail(format!("wayface renderer: {error}"));
            return;
        }
        self.dirty = false;
    }

    fn editor_overlays(
        text: &str,
        cursor: usize,
        selection: Option<std::ops::Range<usize>>,
        renderer: &mut Renderer,
        viewport: InputViewport,
        physical_text: Text<'_>,
    ) -> Result<(Vec<RoundedRect>, Vec<RoundedRect>, f32), String> {
        let caret_width = InputViewport::caret_width(physical_text.size);
        let caret_offset = renderer.measure_text(Text::new(
            &text[..cursor],
            physical_text.family,
            physical_text.baseline,
            physical_text.size,
            physical_text.color,
        ))?;
        let scroll = viewport.scroll_offset(caret_offset, caret_width);
        let mut underlays = Vec::with_capacity(3);
        if let Some(selection) = selection {
            let selection_start = selection.start;
            let selection_end = selection.end;
            let selected_width = renderer.measure_text(Text::new(
                &text[selection_start..selection_end],
                physical_text.family,
                physical_text.baseline,
                physical_text.size,
                physical_text.color,
            ))?;
            if selected_width > 0.0 {
                underlays.push(RoundedRect::new(
                    Rect::new(
                        physical_text.baseline.0 - scroll
                            + renderer.measure_text(Text::new(
                                &text[..selection_start],
                                physical_text.family,
                                physical_text.baseline,
                                physical_text.size,
                                physical_text.color,
                            ))?,
                        viewport.line_bounds.y,
                        selected_width,
                        viewport.line_bounds.height,
                    ),
                    CornerRadii::all(2.0),
                    theme::INPUT_SELECTION,
                ));
            }
        }
        let caret_x = physical_text.baseline.0 - scroll + caret_offset;
        let caret = vec![RoundedRect::new(
            Rect::new(
                caret_x,
                viewport.line_bounds.y,
                caret_width,
                viewport.line_bounds.height,
            ),
            CornerRadii::all(0.0),
            theme::INPUT_CARET,
        )];
        Ok((underlays, caret, scroll))
    }

    fn apply_key_input(&mut self, input: KeyInput, reset_caret: bool) -> bool {
        let is_editor_input = !matches!(input, KeyInput::Action(KeyAction::Dismiss));
        let caret_became_visible = is_editor_input
            && reset_caret
            && self.input_timing.reset_after_editor_input(self.now());
        let changed = match input {
            KeyInput::Text(text) | KeyInput::ComposedText(text) => {
                let changed = self.query.insert(&text);
                if changed {
                    self.selected_app = 0;
                    self.app_scroll_rows = 0;
                }
                changed
            }
            KeyInput::Action(action) => {
                let changed = self.apply_key_action(action);
                if matches!(
                    action,
                    KeyAction::Backspace { .. } | KeyAction::Delete { .. }
                ) && changed
                {
                    self.selected_app = 0;
                    self.app_scroll_rows = 0;
                }
                changed
            }
        };
        if changed {
            self.update_hovered_app();
        }
        if changed || caret_became_visible {
            self.mark_dirty();
        }
        changed
    }

    fn apply_key_action(&mut self, action: KeyAction) -> bool {
        match action {
            KeyAction::Dismiss => {
                self.running = false;
                self.input_timing.stop_repeat();
                false
            }
            KeyAction::Backspace { by_word } => self.query.apply(EditAction::Backspace { by_word }),
            KeyAction::Delete { by_word } => self.query.apply(EditAction::Delete { by_word }),
            KeyAction::Left { extend, by_word } => {
                let changed = self.query.apply(EditAction::MoveLeft { extend, by_word });
                if changed {
                    changed
                } else {
                    self.move_selected_app(GridDirection::Left)
                }
            }
            KeyAction::Right { extend, by_word } => {
                let changed = self.query.apply(EditAction::MoveRight { extend, by_word });
                if changed {
                    changed
                } else {
                    self.move_selected_app(GridDirection::Right)
                }
            }
            KeyAction::Up => self.move_selected_app(GridDirection::Up),
            KeyAction::Down => self.move_selected_app(GridDirection::Down),
            KeyAction::Home { extend } => self.query.apply(EditAction::Home { extend }),
            KeyAction::End { extend } => self.query.apply(EditAction::End { extend }),
            KeyAction::SelectAll => self.query.apply(EditAction::SelectAll),
            KeyAction::Copy => {
                self.copy_selection(false);
                false
            }
            KeyAction::Cut => {
                let changed = self.copy_selection(true);
                if changed {
                    self.selected_app = 0;
                    self.app_scroll_rows = 0;
                }
                changed
            }
            KeyAction::Paste => {
                self.begin_paste();
                false
            }
            KeyAction::Activate => self.launch_selected_app(),
        }
    }

    fn visible_apps(&self) -> Vec<&AppEntry> {
        self.apps
            .iter()
            .filter(|app| app.matches(self.query.text()))
            .collect()
    }

    fn launch_selected_app(&mut self) -> bool {
        let apps = self.visible_apps();
        let Some(app) = apps.get(self.selected_app).copied() else {
            return false;
        };
        match launch_app(app) {
            Ok(()) => {
                self.running = false;
                self.input_timing.stop_repeat();
                true
            }
            Err(error) => {
                eprintln!("wayface: {error}");
                false
            }
        }
    }

    fn move_selected_app(&mut self, direction: GridDirection) -> bool {
        let count = self.visible_apps().len();
        let Some(selected) =
            move_grid_selection(self.selected_app, count, self.app_grid().columns, direction)
        else {
            return false;
        };
        self.selected_app = selected;
        self.reveal_selected_app(count);
        self.update_hovered_app();
        true
    }

    fn scroll_app_grid(&mut self, rows: i32) -> bool {
        let count = self.visible_apps().len();
        let grid = self.app_grid();
        let next = self
            .app_scroll_rows
            .saturating_add_signed(rows as isize)
            .min(grid.max_scroll_rows(count));
        if next == self.app_scroll_rows {
            return false;
        }
        self.app_scroll_rows = next;
        self.update_hovered_app();
        true
    }

    fn reveal_selected_app(&mut self, count: usize) {
        let grid = self.app_grid();
        let selected_row = self.selected_app / grid.columns;
        let visible_rows = grid.visible_rows();
        let max_scroll = grid.max_scroll_rows(count);
        if selected_row < self.app_scroll_rows {
            self.app_scroll_rows = selected_row;
        } else if selected_row >= self.app_scroll_rows.saturating_add(visible_rows) {
            self.app_scroll_rows = selected_row
                .saturating_add(1)
                .saturating_sub(visible_rows)
                .min(max_scroll);
        }
    }

    fn copy_selection(&mut self, cut: bool) -> bool {
        let Some(serial) = self.selection_serial.map(SelectionSerial::value) else {
            return false;
        };
        let Some(selected) = self.query.selected_text() else {
            return false;
        };
        let end = selected.len().min(CLIPBOARD_LIMIT);
        let end = selected.floor_char_boundary(end);
        if end == 0 || self.data_device_manager.is_null() || self.data_device.is_null() {
            return false;
        }
        if self.clipboard_source.is_some()
            && self.retired_clipboard_sources.len() >= MAX_RETIRED_CLIPBOARD_SOURCES
        {
            eprintln!("wayface: too many retired clipboard sources");
            return false;
        }
        let selected = selected.as_bytes()[..end].to_vec();
        // SAFETY: The manager and device are live for the active seat and this source is owned here.
        let source = unsafe { data_device_manager_create_data_source(self.data_device_manager) };
        if source.is_null()
            // SAFETY: The app owns the just-created source until cancelled or teardown.
            || unsafe { add_listener(source.cast(), &DATA_SOURCE_LISTENER, (self as *mut Self).cast()) }.is_err()
        {
            // SAFETY: A null proxy is harmless; a listener-less new proxy is locally owned.
            unsafe { proxy_destroy(source.cast()) };
            return false;
        }
        // SAFETY: The source is live and advertises exactly the MIME types handled by `data_source_send`.
        unsafe {
            data_source_offer(source, c"text/plain;charset=utf-8".as_ptr());
            data_source_offer(source, c"text/plain".as_ptr());
            data_device_set_selection(self.data_device, source, serial);
        }
        self.replace_clipboard_source(ClipboardSource {
            proxy: source,
            text: selected,
        });
        if cut {
            self.query.apply(EditAction::Delete { by_word: false })
        } else {
            false
        }
    }

    fn preferred_scale(&self) -> i32 {
        self.entered_outputs
            .iter()
            .filter_map(|name| self.outputs.iter().find(|output| output.name == *name))
            .map(|output| output.scale.max(1))
            .max()
            .unwrap_or(1)
    }

    fn remove_output(&mut self, name: u32) -> Option<*mut wl_output> {
        let index = self.outputs.iter().position(|output| output.name == name)?;
        let output = self.outputs.remove(index);
        self.entered_outputs.retain(|entered| *entered != name);
        Some(output.proxy)
    }

    fn update_buffer_scale(&mut self) -> bool {
        let scale = self.preferred_scale();
        if scale != self.buffer_scale {
            self.buffer_scale = scale;
            true
        } else {
            false
        }
    }

    unsafe fn apply_buffer_scale(&mut self) {
        if !self.update_buffer_scale() {
            return;
        }
        if !self.surface.is_null() {
            // SAFETY: startup requires wl_compositor v3 and scale is guaranteed positive.
            unsafe { surface_set_buffer_scale(self.surface, self.buffer_scale) };
        }
        self.mark_dirty();
    }

    fn clear_keyboard_focus(&mut self) {
        if let Some(keyboard) = self.keyboard_state.as_mut() {
            keyboard.reset_composition();
        }
        self.keyboard_focused = false;
        self.keyboard_focus_surface = ptr::null_mut();
        if matches!(self.selection_serial, Some(SelectionSerial::Keyboard(_))) {
            self.selection_serial = None;
        }
        if self.input_timing.focus_lost() {
            self.mark_dirty();
        }
    }

    unsafe fn destroy_input(&mut self) {
        // SAFETY: These are local objects. Avoid release requests because the seat may already be gone.
        self.clear_keyboard_focus();
        self.keyboard_state = None;
        self.keyboard_repeat = None;
        self.pointer_drag.end();
        self.pointer_enter_serial = None;
        self.previous_pointer_click = None;
        self.selection_serial = None;
        unsafe { proxy_destroy(self.cursor_shape_device.cast()) };
        unsafe { proxy_destroy(self.pointer.cast()) };
        unsafe { proxy_destroy(self.keyboard.cast()) };
        self.pointer = ptr::null_mut();
        self.cursor_shape_device = ptr::null_mut();
        self.keyboard = ptr::null_mut();
    }

    unsafe fn destroy_surface(&mut self) {
        // SAFETY: Renderer owns the wl_egl_window, so it must be dropped before its wl_surface.
        self.renderer.take();
        self.input_timing.focus_lost();
        unsafe { proxy_destroy(self.frame_callback.cast()) };
        unsafe { proxy_destroy(self.layer.cast()) };
        unsafe { proxy_destroy(self.surface.cast()) };
        self.frame_callback = ptr::null_mut();
        self.layer = ptr::null_mut();
        self.surface = ptr::null_mut();
    }

    fn pointer_press(&mut self, time_millis: u32) {
        let input = self.panel.search_input(self.width, self.height);
        let target = pointer_press_target(
            self.panel
                .contains(self.width, self.height, self.pointer_x, self.pointer_y),
            input,
            self.pointer_x as f32,
            self.pointer_y as f32,
        );
        if target == PointerPressTarget::Dismiss {
            self.previous_pointer_click = None;
            self.running = false;
            self.input_timing.stop_repeat();
            return;
        }
        if target == PointerPressTarget::Ignore {
            let count = self.visible_apps().len();
            if let Some(index) =
                self.app_grid()
                    .hit(self.pointer_x as f32, self.pointer_y as f32, count)
            {
                self.selected_app = index;
                self.launch_selected_app();
            }
            self.previous_pointer_click = None;
            return;
        }
        let Some(boundary) = self.pointer_text_boundary() else {
            eprintln!("wayface: unable to map pointer position to text boundary");
            return;
        };
        self.pointer_drag.begin();
        let caret_became_visible = self.input_timing.reset_after_editor_input(self.now());
        let click_count = next_click_count(
            self.previous_pointer_click,
            time_millis,
            self.pointer_x,
            self.pointer_y,
        );
        self.previous_pointer_click = Some(PointerClick {
            time_millis,
            x: self.pointer_x,
            y: self.pointer_y,
            count: click_count,
        });
        let changed = match click_count {
            1 => self.query.place_caret(boundary),
            2 => {
                self.pointer_drag.end();
                self.query.select_word_at(boundary)
            }
            3 => {
                self.pointer_drag.end();
                self.query.apply(EditAction::SelectAll)
            }
            _ => unreachable!(),
        };
        if changed || caret_became_visible {
            self.mark_dirty();
        }
    }

    fn app_grid(&self) -> AppGrid {
        self.panel
            .app_grid(self.width, self.height, self.app_scroll_rows)
    }

    fn pointer_motion(&mut self) {
        let hovered_app_changed = self.update_hovered_app();
        if !self.pointer_drag.active {
            if hovered_app_changed {
                self.mark_dirty();
            }
            return;
        }
        let mapped_boundary = self.pointer_text_boundary();
        let boundary = self.pointer_drag.motion_boundary(mapped_boundary);
        let Some(boundary) = boundary else {
            if hovered_app_changed {
                self.mark_dirty();
            }
            return;
        };
        let caret_became_visible = self.input_timing.reset_after_editor_input(self.now());
        if self.query.move_to(boundary, true) || caret_became_visible || hovered_app_changed {
            self.mark_dirty();
        }
    }

    fn update_hovered_app(&mut self) -> bool {
        let hovered_app = self.app_grid().hit(
            self.pointer_x as f32,
            self.pointer_y as f32,
            self.visible_apps().len(),
        );
        if hovered_app == self.hovered_app {
            return false;
        }
        self.hovered_app = hovered_app;
        true
    }

    fn pointer_text_boundary(&mut self) -> Option<usize> {
        let scale = self.buffer_scale as f32;
        let input = self.panel.search_input(self.width, self.height);
        let text_size = theme::INPUT_TEXT_SIZE * scale;
        let pixel_size = text_size.round().max(1.0) as u32;
        let renderer = self.renderer.as_mut()?;
        let metrics = match renderer.line_metrics(FontFamily::SystemUi, pixel_size) {
            Ok(metrics) => metrics,
            Err(error) => {
                self.fail(format!("font line measurement failed: {error}"));
                return None;
            }
        };
        let text = self.query.text();
        let text_style = Text::new(
            "",
            FontFamily::SystemUi,
            (0.0, 0.0),
            text_size,
            theme::INPUT_TEXT,
        );
        let caret_offset = match renderer.measure_text(Text::new(
            text,
            text_style.family,
            text_style.baseline,
            text_style.size,
            text_style.color,
        )) {
            Ok(width) => width,
            Err(error) => {
                self.fail(format!("text measurement failed: {error}"));
                return None;
            }
        };
        let advances = match text
            .chars()
            .map(|character| {
                let mut utf8 = [0; 4];
                renderer.measure_text(Text::new(
                    character.encode_utf8(&mut utf8),
                    text_style.family,
                    text_style.baseline,
                    text_style.size,
                    text_style.color,
                ))
            })
            .collect::<Result<Vec<_>, _>>()
        {
            Ok(advances) => advances,
            Err(error) => {
                self.fail(format!("text measurement failed: {error}"));
                return None;
            }
        };
        Some(pointer_text_boundary_for(
            text,
            self.pointer_x as f32,
            input,
            scale,
            metrics,
            caret_offset,
            &advances,
        ))
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // SAFETY: All calls only free local client proxy state; no protocol request is sent during teardown.
        unsafe {
            self.destroy_input();
            self.destroy_clipboard();
            self.destroy_surface();
            for output in &self.outputs {
                proxy_destroy(output.proxy.cast());
            }
            proxy_destroy(self.seat.cast());
            proxy_destroy(self.cursor_shape_device.cast());
            proxy_destroy(self.cursor_shape_manager.cast());
            proxy_destroy(self.data_device_manager.cast());
            proxy_destroy(self.layer_shell.cast());
            proxy_destroy(self.compositor.cast());
            proxy_destroy(self.registry.cast());
            if !self.display.is_null() {
                wl_display_disconnect(self.display);
            }
        }
    }
}

unsafe fn app_from_data<'a>(data: *mut c_void) -> Option<&'a mut App> {
    // SAFETY: Wayland only receives the non-null pointer to the stack-owned App from `run`.
    unsafe { data.cast::<App>().as_mut() }
}

unsafe extern "C" fn registry_global(
    data: *mut c_void,
    registry: *mut wl_registry,
    name: u32,
    interface: *const c_char,
    version: u32,
) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    if interface.is_null() {
        app.fail("the Wayland registry sent a null interface name");
        return;
    }
    // SAFETY: The protocol supplies a NUL-terminated interface name for this callback.
    let interface = unsafe { CStr::from_ptr(interface) }.to_bytes();
    // SAFETY: Registry and interface metadata are live for the callback's duration.
    unsafe {
        if interface == b"wl_compositor" && app.compositor.is_null() {
            app.compositor = registry_bind(
                registry,
                name,
                c"wl_compositor".as_ptr(),
                version.min(4),
                &raw const wl_compositor_interface,
            )
            .cast();
            app.compositor_name = Some(name);
            app.compositor_version = version.min(4);
        } else if interface == b"zwlr_layer_shell_v1" && app.layer_shell.is_null() {
            app.layer_shell = registry_bind(
                registry,
                name,
                c"zwlr_layer_shell_v1".as_ptr(),
                version.min(4),
                &raw const ZWLR_LAYER_SHELL_V1_INTERFACE,
            )
            .cast();
            app.layer_shell_name = Some(name);
            app.layer_shell_version = version.min(4);
        } else if interface == b"wl_seat" && app.seat.is_null() {
            app.seat = registry_bind(
                registry,
                name,
                c"wl_seat".as_ptr(),
                version.min(5),
                &raw const wl_seat_interface,
            )
            .cast();
            app.seat_name = Some(name);
            if app.seat.is_null() || add_listener(app.seat.cast(), &SEAT_LISTENER, data).is_err() {
                app.fail("unable to register the wl_seat listener");
            } else {
                app.ensure_seat_features(data);
            }
        } else if interface == b"wp_cursor_shape_manager_v1" && app.cursor_shape_manager.is_null() {
            app.cursor_shape_manager = registry_bind(
                registry,
                name,
                c"wp_cursor_shape_manager_v1".as_ptr(),
                version.min(1),
                &raw const WP_CURSOR_SHAPE_MANAGER_V1_INTERFACE,
            )
            .cast();
            if app.cursor_shape_manager.is_null() {
                // Optional protocol: retain normal pointer behavior without cursor-shape control.
            } else {
                app.cursor_shape_manager_name = Some(name);
                app.ensure_seat_features(data);
            }
        } else if interface == b"wl_data_device_manager" && app.data_device_manager.is_null() {
            app.data_device_manager = registry_bind(
                registry,
                name,
                c"wl_data_device_manager".as_ptr(),
                version.min(1),
                &raw const wl_data_device_manager_interface,
            )
            .cast();
            app.data_device_manager_name = Some(name);
            app.ensure_seat_features(data);
        } else if interface == b"wl_output" {
            let output: *mut wl_output = registry_bind(
                registry,
                name,
                c"wl_output".as_ptr(),
                version.min(2),
                &raw const wl_output_interface,
            )
            .cast();
            if output.is_null() || add_listener(output.cast(), &OUTPUT_LISTENER, data).is_err() {
                app.fail("unable to register the wl_output listener");
            } else {
                app.outputs.push(Output {
                    name,
                    proxy: output,
                    scale: 1,
                });
            }
        }
    }
}

unsafe extern "C" fn registry_remove(data: *mut c_void, _: *mut wl_registry, name: u32) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    // SAFETY: Removed globals permit only local proxy destruction.
    unsafe {
        if app.compositor_name == Some(name) {
            app.destroy_surface();
            proxy_destroy(app.compositor.cast());
            app.compositor = ptr::null_mut();
            app.fail("wl_compositor was removed");
        } else if app.layer_shell_name == Some(name) {
            app.destroy_surface();
            proxy_destroy(app.layer_shell.cast());
            app.layer_shell = ptr::null_mut();
            app.fail("wlr-layer-shell was removed");
        } else if app.seat_name == Some(name) {
            app.destroy_input();
            app.destroy_clipboard();
            proxy_destroy(app.seat.cast());
            app.seat = ptr::null_mut();
            app.fail("wl_seat was removed");
        } else if app.cursor_shape_manager_name == Some(name) {
            proxy_destroy(app.cursor_shape_device.cast());
            proxy_destroy(app.cursor_shape_manager.cast());
            app.cursor_shape_device = ptr::null_mut();
            app.cursor_shape_manager = ptr::null_mut();
            app.cursor_shape_manager_name = None;
        } else if app.data_device_manager_name == Some(name) {
            app.destroy_clipboard();
            proxy_destroy(app.data_device_manager.cast());
            app.data_device_manager = ptr::null_mut();
            app.data_device_manager_name = None;
        } else if let Some(output) = app.remove_output(name) {
            proxy_destroy(output.cast());
            app.apply_buffer_scale();
        }
    }
}

unsafe extern "C" fn layer_configure(
    data: *mut c_void,
    _: *mut zwlr_layer_surface_v1,
    serial: u32,
    width: u32,
    height: u32,
) {
    if let Some(app) = unsafe { app_from_data(data) } {
        unsafe { app.configure(serial, width, height) };
    }
}
unsafe extern "C" fn layer_closed(data: *mut c_void, _: *mut zwlr_layer_surface_v1) {
    if let Some(app) = unsafe { app_from_data(data) } {
        app.input_timing.focus_lost();
        app.running = false;
    }
}

unsafe extern "C" fn surface_enter(data: *mut c_void, _: *mut wl_surface, output: *mut wl_output) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    if let Some(entry) = app.outputs.iter().find(|entry| entry.proxy == output)
        && !app.entered_outputs.contains(&entry.name)
    {
        app.entered_outputs.push(entry.name);
    }
    unsafe { app.apply_buffer_scale() };
}
unsafe extern "C" fn surface_leave(data: *mut c_void, _: *mut wl_surface, output: *mut wl_output) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    if let Some(entry) = app.outputs.iter().find(|entry| entry.proxy == output) {
        app.entered_outputs.retain(|name| *name != entry.name);
    }
    unsafe { app.apply_buffer_scale() };
}

unsafe extern "C" fn frame_done(data: *mut c_void, callback: *mut wl_callback, _: u32) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    // SAFETY: The callback has delivered its one event and is now only freed locally.
    unsafe { proxy_destroy(callback.cast()) };
    if app.frame_callback == callback {
        app.frame_callback = ptr::null_mut();
        app.frame_ready = true;
        app.try_render();
    }
}

unsafe extern "C" fn seat_capabilities(data: *mut c_void, seat: *mut wl_seat, capabilities: u32) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    // SAFETY: Capability-created proxies belong to the current live seat.
    unsafe {
        if capabilities & WL_SEAT_CAPABILITY_POINTER != 0 && app.pointer.is_null() {
            app.pointer = seat_get_pointer(seat);
            if app.pointer.is_null()
                || add_listener(app.pointer.cast(), &POINTER_LISTENER, data).is_err()
            {
                app.fail("unable to register the wl_pointer listener");
            } else {
                app.ensure_seat_features(data);
            }
        } else if capabilities & WL_SEAT_CAPABILITY_POINTER == 0 {
            proxy_destroy(app.cursor_shape_device.cast());
            app.cursor_shape_device = ptr::null_mut();
            app.pointer_enter_serial = None;
            if matches!(app.selection_serial, Some(SelectionSerial::Pointer(_))) {
                app.selection_serial = None;
            }
            proxy_destroy(app.pointer.cast());
            app.pointer = ptr::null_mut();
        }
        match keyboard_capability_transition(!app.keyboard.is_null(), capabilities) {
            KeyboardCapabilityTransition::Acquire => {
                app.keyboard = seat_get_keyboard(seat);
                if app.keyboard.is_null()
                    || add_listener(app.keyboard.cast(), &KEYBOARD_LISTENER, data).is_err()
                {
                    app.fail("unable to register the wl_keyboard listener");
                } else {
                    match Keyboard::new() {
                        Ok(keyboard) => {
                            if let Some(diagnostic) = keyboard.compose_diagnostic() {
                                eprintln!("wayface: {diagnostic}");
                            }
                            app.keyboard_state = Some(keyboard);
                        }
                        Err(error) => app.fail(error),
                    }
                }
            }
            KeyboardCapabilityTransition::Release => {
                app.clear_keyboard_focus();
                app.keyboard_state = None;
                app.keyboard_repeat = None;
                proxy_destroy(app.keyboard.cast());
                app.keyboard = ptr::null_mut();
            }
            KeyboardCapabilityTransition::Unchanged => {}
        }
    }
}
unsafe extern "C" fn seat_name(_: *mut c_void, _: *mut wl_seat, _: *const c_char) {}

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
unsafe extern "C" fn output_scale(data: *mut c_void, output: *mut wl_output, scale: i32) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    if let Some(entry) = app.outputs.iter_mut().find(|entry| entry.proxy == output) {
        entry.scale = scale.max(1);
    }
    unsafe { app.apply_buffer_scale() };
}
unsafe extern "C" fn output_name(_: *mut c_void, _: *mut wl_output, _: *const c_char) {}
unsafe extern "C" fn output_description(_: *mut c_void, _: *mut wl_output, _: *const c_char) {}

unsafe extern "C" fn pointer_enter(
    data: *mut c_void,
    _: *mut wl_pointer,
    serial: u32,
    _: *mut wl_surface,
    x: i32,
    y: i32,
) {
    if let Some(app) = unsafe { app_from_data(data) } {
        app.pointer_x = x >> 8;
        app.pointer_y = y >> 8;
        app.pointer_enter_serial = Some(serial);
        if app.update_hovered_app() {
            app.mark_dirty();
        }
        unsafe { app.set_default_pointer_cursor() };
    }
}
unsafe extern "C" fn pointer_leave(
    data: *mut c_void,
    _: *mut wl_pointer,
    _: u32,
    _: *mut wl_surface,
) {
    if let Some(app) = unsafe { app_from_data(data) } {
        app.pointer_drag.end();
        app.pointer_enter_serial = None;
        app.previous_pointer_click = None;
        if app.hovered_app.take().is_some() {
            app.mark_dirty();
        }
        if matches!(app.selection_serial, Some(SelectionSerial::Pointer(_))) {
            app.selection_serial = None;
        }
    }
}
unsafe extern "C" fn pointer_motion(data: *mut c_void, _: *mut wl_pointer, _: u32, x: i32, y: i32) {
    if let Some(app) = unsafe { app_from_data(data) } {
        app.pointer_x = x >> 8;
        app.pointer_y = y >> 8;
        app.pointer_motion();
    }
}
unsafe extern "C" fn pointer_button(
    data: *mut c_void,
    _: *mut wl_pointer,
    serial: u32,
    time_millis: u32,
    button: u32,
    state: u32,
) {
    if button != BTN_LEFT {
        return;
    }
    if let Some(app) = unsafe { app_from_data(data) } {
        match state {
            WL_POINTER_BUTTON_STATE_PRESSED => {
                app.selection_serial = Some(SelectionSerial::Pointer(serial));
                app.pointer_press(time_millis);
            }
            WL_POINTER_BUTTON_STATE_RELEASED => app.pointer_drag.end(),
            _ => {}
        }
    }
}
unsafe extern "C" fn pointer_axis(_: *mut c_void, _: *mut wl_pointer, _: u32, _: u32, _: i32) {}
unsafe extern "C" fn pointer_frame(_: *mut c_void, _: *mut wl_pointer) {}
unsafe extern "C" fn pointer_axis_source(_: *mut c_void, _: *mut wl_pointer, _: u32) {}
unsafe extern "C" fn pointer_axis_stop(_: *mut c_void, _: *mut wl_pointer, _: u32, _: u32) {}
unsafe extern "C" fn pointer_axis_discrete(
    data: *mut c_void,
    _: *mut wl_pointer,
    axis: u32,
    discrete: i32,
) {
    if axis == WL_POINTER_AXIS_VERTICAL_SCROLL
        && let Some(app) = unsafe { app_from_data(data) }
        && app.scroll_app_grid(discrete)
    {
        app.mark_dirty();
    }
}

unsafe extern "C" fn keyboard_keymap(
    data: *mut c_void,
    _: *mut wl_keyboard,
    format: u32,
    fd: i32,
    size: u32,
) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        Keyboard::close_keymap_fd(fd);
        return;
    };
    app.input_timing.stop_repeat();
    let Some(keyboard) = app.keyboard_state.as_mut() else {
        Keyboard::close_keymap_fd(fd);
        app.fail("wl_keyboard.keymap arrived without keyboard state");
        return;
    };
    if let Err(error) = keyboard.install_keymap(format, fd, size) {
        app.fail(error);
    }
}
unsafe extern "C" fn keyboard_enter(
    data: *mut c_void,
    _: *mut wl_keyboard,
    serial: u32,
    surface: *mut wl_surface,
    _: *mut c_void,
) {
    if let Some(app) = unsafe { app_from_data(data) }
        && surface == app.surface
    {
        app.keyboard_focused = true;
        app.keyboard_focus_surface = surface;
        app.selection_serial = Some(SelectionSerial::Keyboard(serial));
        if app.input_timing.focus_gained(app.now()) {
            app.mark_dirty();
        }
    }
}
unsafe extern "C" fn keyboard_leave(
    data: *mut c_void,
    _: *mut wl_keyboard,
    _: u32,
    surface: *mut wl_surface,
) {
    if let Some(app) = unsafe { app_from_data(data) }
        && app.keyboard_focus_surface == surface
    {
        app.clear_keyboard_focus();
    }
}
unsafe extern "C" fn keyboard_key(
    data: *mut c_void,
    _: *mut wl_keyboard,
    serial: u32,
    _: u32,
    key: u32,
    state: u32,
) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    if state != WL_KEYBOARD_KEY_STATE_PRESSED {
        app.input_timing.stop_repeat_for(key);
        return;
    }
    if !keyboard_press_targets_app_surface(
        app.keyboard_focused,
        app.keyboard_focus_surface,
        app.surface,
    ) {
        return;
    }
    app.selection_serial = Some(SelectionSerial::Keyboard(serial));
    let input = app
        .keyboard_state
        .as_mut()
        .and_then(|keyboard| keyboard.input_for_key(key));
    if let Some(input) = input {
        let now = app.now();
        if let Some(repeat_input) = app
            .keyboard_state
            .as_ref()
            .and_then(|keyboard| keyboard.repeat_input_for_key(&input, key))
        {
            app.input_timing
                .start_repeat(key, &repeat_input, app.keyboard_repeat, now);
        }
        app.apply_key_input(input, true);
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
    if let Some(app) = unsafe { app_from_data(data) }
        && let Some(keyboard) = app.keyboard_state.as_mut()
    {
        keyboard.update_modifiers(depressed, latched, locked, group);
    }
}
unsafe extern "C" fn keyboard_repeat_info(
    data: *mut c_void,
    _: *mut wl_keyboard,
    rate: i32,
    delay: i32,
) {
    if let Some(app) = unsafe { app_from_data(data) } {
        app.keyboard_repeat = KeyRepeat::from_wayland(rate, delay);
        if app.keyboard_repeat.is_none() {
            app.input_timing.stop_repeat();
        }
    }
}

unsafe extern "C" fn data_device_offer(
    data: *mut c_void,
    _: *mut wl_data_device,
    offer: *mut wl_data_offer,
) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    if offer.is_null()
        // SAFETY: The callback-introduced offer is owned by this client if non-null.
        || unsafe { add_listener(offer.cast(), &DATA_OFFER_LISTENER, data) }.is_err()
    {
        // SAFETY: A null proxy is harmless; a listener-less offer must not leak.
        unsafe { proxy_destroy(offer.cast()) };
        return;
    }
    app.clipboard_offers.push(ClipboardOffer {
        proxy: offer,
        utf8: false,
        plain: false,
    });
}

unsafe extern "C" fn data_offer_mime(
    data: *mut c_void,
    offer: *mut wl_data_offer,
    mime: *const c_char,
) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    if mime.is_null() {
        return;
    }
    // SAFETY: Wayland provides a NUL-terminated MIME name for this callback.
    let mime = unsafe { CStr::from_ptr(mime) }.to_bytes();
    if let Some(entry) = app.clipboard_offer_mut(offer) {
        entry.utf8 |= mime == b"text/plain;charset=utf-8";
        entry.plain |= mime == b"text/plain";
    }
}

unsafe extern "C" fn data_device_enter(
    data: *mut c_void,
    _: *mut wl_data_device,
    _: u32,
    _: *mut wl_surface,
    _: i32,
    _: i32,
    offer: *mut wl_data_offer,
) {
    if let Some(app) = unsafe { app_from_data(data) } {
        app.drag_offer = offer;
    }
}
unsafe extern "C" fn data_device_leave(data: *mut c_void, _: *mut wl_data_device) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    let offer = app.drag_offer;
    app.drag_offer = ptr::null_mut();
    if offer == app.selection_offer || offer.is_null() {
        return;
    }
    if let Some(index) = app
        .clipboard_offers
        .iter()
        .position(|entry| entry.proxy == offer)
    {
        let offer = app.clipboard_offers.remove(index);
        // SAFETY: This drag offer is no longer valid after `leave` and is locally owned.
        unsafe { proxy_destroy(offer.proxy.cast()) };
    }
}
unsafe extern "C" fn data_device_motion(
    _: *mut c_void,
    _: *mut wl_data_device,
    _: u32,
    _: i32,
    _: i32,
) {
}
unsafe extern "C" fn data_device_drop(_: *mut c_void, _: *mut wl_data_device) {}
unsafe extern "C" fn data_device_selection(
    data: *mut c_void,
    _: *mut wl_data_device,
    offer: *mut wl_data_offer,
) {
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    let old = app.selection_offer;
    app.selection_offer = offer;
    if old.is_null() || old == offer || old == app.drag_offer {
        return;
    }
    if let Some(index) = app
        .clipboard_offers
        .iter()
        .position(|entry| entry.proxy == old)
    {
        let old = app.clipboard_offers.remove(index);
        // SAFETY: The replaced selection offer is locally owned and no longer selected.
        unsafe { proxy_destroy(old.proxy.cast()) };
    }
}

unsafe extern "C" fn data_source_target(_: *mut c_void, _: *mut wl_data_source, _: *const c_char) {}
unsafe extern "C" fn data_source_send(
    data: *mut c_void,
    source: *mut wl_data_source,
    mime: *const c_char,
    fd: i32,
) {
    if fd < 0 {
        return;
    }
    // SAFETY: Wayland transfers ownership of the descriptor to this callback.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let Some(app) = (unsafe { app_from_data(data) }) else {
        return;
    };
    if mime.is_null() {
        return;
    }
    // SAFETY: Wayland provides a NUL-terminated MIME name for this callback.
    let mime = unsafe { CStr::from_ptr(mime) }.to_bytes();
    if mime != b"text/plain;charset=utf-8" && mime != b"text/plain" {
        return;
    }
    let Some(text) = app.clipboard_source_text(source).map(ToOwned::to_owned) else {
        return;
    };
    match ClipboardWrite::new(fd, text) {
        Ok(write) => {
            if !app.enqueue_clipboard_write(write) {
                eprintln!("wayface: too many concurrent clipboard transfers");
            }
        }
        Err(error) => eprintln!("wayface: {error}"),
    }
}
unsafe extern "C" fn data_source_cancelled(data: *mut c_void, source: *mut wl_data_source) {
    if let Some(app) = unsafe { app_from_data(data) }
        && let Some(source) = app.take_clipboard_source(source)
    {
        // SAFETY: The compositor cancelled this client-owned source.
        unsafe { proxy_destroy(source.proxy.cast()) };
    }
}

static REGISTRY_LISTENER: RegistryListener = RegistryListener {
    global: registry_global,
    global_remove: registry_remove,
};
static LAYER_LISTENER: LayerListener = LayerListener {
    configure: layer_configure,
    closed: layer_closed,
};
static SURFACE_LISTENER: SurfaceListener = SurfaceListener {
    enter: surface_enter,
    leave: surface_leave,
};
static FRAME_LISTENER: CallbackListener = CallbackListener { done: frame_done };
static SEAT_LISTENER: SeatListener = SeatListener {
    capabilities: seat_capabilities,
    name: seat_name,
};
static OUTPUT_LISTENER: OutputListener = OutputListener {
    geometry: output_geometry,
    mode: output_mode,
    done: output_done,
    scale: output_scale,
    name: output_name,
    description: output_description,
};
static POINTER_LISTENER: PointerListener = PointerListener {
    enter: pointer_enter,
    leave: pointer_leave,
    motion: pointer_motion,
    button: pointer_button,
    axis: pointer_axis,
    frame: pointer_frame,
    axis_source: pointer_axis_source,
    axis_stop: pointer_axis_stop,
    axis_discrete: pointer_axis_discrete,
};
static KEYBOARD_LISTENER: KeyboardListener = KeyboardListener {
    keymap: keyboard_keymap,
    enter: keyboard_enter,
    leave: keyboard_leave,
    key: keyboard_key,
    modifiers: keyboard_modifiers,
    repeat_info: keyboard_repeat_info,
};
static DATA_DEVICE_LISTENER: DataDeviceListener = DataDeviceListener {
    data_offer: data_device_offer,
    enter: data_device_enter,
    leave: data_device_leave,
    motion: data_device_motion,
    drop: data_device_drop,
    selection: data_device_selection,
};
static DATA_OFFER_LISTENER: DataOfferListener = DataOfferListener {
    offer: data_offer_mime,
};
static DATA_SOURCE_LISTENER: DataSourceListener = DataSourceListener {
    target: data_source_target,
    send: data_source_send,
    cancelled: data_source_cancelled,
};

#[cfg(test)]
mod tests {
    use super::{
        App, AppGrid, ClipboardOffer, ClipboardSource, GridDirection, KeyboardCapabilityTransition,
        MAX_CLIPBOARD_WRITES, Output, PointerClick, PointerDrag, PointerPressTarget,
        SelectionSerial, WL_KEYBOARD_KEY_STATE_PRESSED, keyboard_capability_transition,
        keyboard_key, move_grid_selection, next_click_count, pointer_enter, pointer_leave,
        pointer_press_target, pointer_text_boundary_for, preferred_clipboard_mime,
        prioritized_icon_indices, should_submit_icon_request,
    };
    use crate::platform::clipboard::{ClipboardRead, ClipboardWrite};
    use crate::platform::icon::IconPixels;
    use crate::platform::icon_worker::{DecodedIcon, IconBitmapKey, IconRequest};
    use crate::platform::xkb::{KeyAction, KeyInput, KeyRepeat};
    use crate::ui::{EditAction, InputViewport, LauncherSearchField, LineMetrics, Rect, TextInput};
    use std::collections::{HashMap, HashSet};
    use std::ptr;
    use std::time::Duration;

    #[test]
    fn clipboard_prefers_explicit_utf8_over_generic_plain_text() {
        let both = ClipboardOffer {
            proxy: ptr::null_mut(),
            utf8: true,
            plain: true,
        };
        assert_eq!(
            preferred_clipboard_mime(&both).unwrap().to_bytes(),
            b"text/plain;charset=utf-8"
        );
        let plain = ClipboardOffer {
            proxy: ptr::null_mut(),
            utf8: false,
            plain: true,
        };
        assert_eq!(
            preferred_clipboard_mime(&plain).unwrap().to_bytes(),
            b"text/plain"
        );
    }

    #[test]
    fn clipboard_source_replacement_retains_each_source_until_cancelled() {
        let mut app = App::new();
        app.replace_clipboard_source(ClipboardSource {
            proxy: ptr::null_mut(),
            text: b"old".to_vec(),
        });
        app.replace_clipboard_source(ClipboardSource {
            proxy: ptr::null_mut(),
            text: b"new".to_vec(),
        });

        assert_eq!(
            app.clipboard_source_text(ptr::null_mut()),
            Some(&b"new"[..])
        );
        assert_eq!(app.retired_clipboard_sources.len(), 1);
        assert_eq!(
            app.take_clipboard_source(ptr::null_mut()).unwrap().text,
            b"new"
        );
        assert_eq!(
            app.take_clipboard_source(ptr::null_mut()).unwrap().text,
            b"old"
        );
    }

    #[test]
    fn clipboard_write_queue_accepts_multiple_transfers_up_to_its_bound() {
        let mut app = App::new();
        let mut reads = Vec::new();
        for _ in 0..MAX_CLIPBOARD_WRITES {
            let (read, write) = ClipboardRead::new(16).expect("create clipboard transfer pipe");
            reads.push(read);
            assert!(app.enqueue_clipboard_write(
                ClipboardWrite::new(write, b"text".to_vec()).expect("configure clipboard writer")
            ));
        }
        let (read, write) = ClipboardRead::new(16).expect("create clipboard transfer pipe");
        reads.push(read);
        assert!(!app.enqueue_clipboard_write(
            ClipboardWrite::new(write, b"text".to_vec()).expect("configure clipboard writer")
        ));
        assert_eq!(app.clipboard_writes.len(), MAX_CLIPBOARD_WRITES);
    }

    #[test]
    fn keyboard_capability_loss_clears_focus_and_selection_authority() {
        let mut app = App::new();
        app.keyboard_focused = true;
        app.keyboard_focus_surface = ptr::dangling_mut();
        app.selection_serial = Some(SelectionSerial::Keyboard(42));

        app.clear_keyboard_focus();

        assert!(!app.keyboard_focused);
        assert!(app.keyboard_focus_surface.is_null());
        assert_eq!(app.selection_serial, None);
    }

    #[test]
    fn keyboard_key_ignores_foreign_focus_presses_but_stops_their_repeats_on_release() {
        let mut app = App::new();
        app.surface = ptr::dangling_mut();
        app.keyboard_focused = true;
        app.keyboard_focus_surface = ptr::null_mut();
        app.input_timing.focus_gained(Duration::ZERO);
        app.input_timing.start_repeat(
            24,
            &KeyInput::Action(KeyAction::Left {
                extend: false,
                by_word: false,
            }),
            Some(KeyRepeat {
                rate_per_second: 30,
                delay_millis: 1,
            }),
            Duration::ZERO,
        );

        // SAFETY: The callback receives a valid mutable App pointer; no Wayland proxy is used.
        unsafe {
            keyboard_key(
                (&mut app as *mut App).cast(),
                ptr::null_mut(),
                42,
                0,
                24,
                WL_KEYBOARD_KEY_STATE_PRESSED,
            );
        }

        // This is a synthetic non-null proxy identity, not an owned Wayland surface.
        app.surface = ptr::null_mut();
        assert_eq!(app.selection_serial, None);
        // SAFETY: As above; the release must remain able to cancel a pending repeat.
        unsafe { keyboard_key((&mut app as *mut App).cast(), ptr::null_mut(), 0, 0, 24, 0) };
        assert_eq!(
            app.input_timing.on_timer(Duration::from_millis(1)).repeat,
            None
        );
    }

    #[test]
    fn configure_churn_keeps_the_newest_size_dirty() {
        let mut app = App::new();

        assert_eq!(app.apply_configure(640, 480), Ok(()));
        assert_eq!(app.apply_configure(960, 540), Ok(()));

        assert_eq!((app.width, app.height), (960, 540));
        assert!(app.dirty);
    }

    #[test]
    fn configure_accepts_i32_dimension_boundaries() {
        let mut app = App::new();

        assert_eq!(
            app.apply_configure(i32::MAX as u32, i32::MAX as u32),
            Ok(())
        );

        assert_eq!((app.width, app.height), (i32::MAX, i32::MAX));
        assert!(app.dirty);
    }

    #[test]
    fn configure_rejects_out_of_range_dimensions_without_mutating_size() {
        let mut app = App::new();
        assert_eq!(app.apply_configure(640, 480), Ok(()));
        app.dirty = false;

        assert_eq!(
            app.apply_configure(i32::MAX as u32 + 1, 480),
            Err("layer configure width exceeds the supported i32 range")
        );
        assert_eq!((app.width, app.height), (640, 480));
        assert!(!app.dirty);
        assert_eq!(
            app.apply_configure(640, i32::MAX as u32 + 1),
            Err("layer configure height exceeds the supported i32 range")
        );
        assert_eq!((app.width, app.height), (640, 480));
        assert!(!app.dirty);
    }

    #[test]
    fn keyboard_capability_loss_and_regain_request_one_release_then_acquire() {
        assert_eq!(
            keyboard_capability_transition(true, 0),
            KeyboardCapabilityTransition::Release
        );
        assert_eq!(
            keyboard_capability_transition(false, 2),
            KeyboardCapabilityTransition::Acquire
        );
        assert_eq!(
            keyboard_capability_transition(true, 2),
            KeyboardCapabilityTransition::Unchanged
        );
    }

    #[test]
    fn output_global_removal_discards_membership_and_recomputes_scale() {
        let mut app = App::new();
        app.outputs = vec![
            Output {
                name: 10,
                proxy: ptr::null_mut(),
                scale: 2,
            },
            Output {
                name: 11,
                proxy: ptr::null_mut(),
                scale: 3,
            },
        ];
        app.entered_outputs = vec![10, 11];
        app.buffer_scale = 3;

        assert!(app.remove_output(11).is_some());
        assert!(app.update_buffer_scale());

        assert_eq!(app.outputs.len(), 1);
        assert_eq!(app.entered_outputs, vec![10]);
        assert_eq!(app.buffer_scale, 2);
        assert!(!app.dirty);
    }

    #[test]
    fn late_icon_result_remains_reusable_after_viewport_change() {
        let mut app = App::new();
        let source = IconBitmapKey {
            desktop_entry: "org.example.App.desktop".into(),
            icon_name: "example".into(),
            width: 48,
            height: 48,
        };

        app.update_visible_icon_sources(HashSet::from([source.clone()]));
        let other = IconBitmapKey {
            desktop_entry: "org.example.Other.desktop".into(),
            icon_name: "other".into(),
            width: 48,
            height: 48,
        };
        app.update_visible_icon_sources(HashSet::from([other]));

        assert!(app.apply_icon_result(DecodedIcon {
            request: IconRequest {
                key: source.clone(),
                generation: app.icon_cache_generation,
            },
            pixels: Ok(IconPixels {
                width: 48,
                height: 48,
                pixels: vec![0; 48 * 48 * 4],
            }),
        }));
        assert_eq!(app.icon_cache_generation, 0);
        assert!(app.icon_pixels.contains_key(&source));
    }

    #[test]
    fn icon_prefetch_is_bounded_and_follows_the_visible_window() {
        let grid = AppGrid {
            bounds: Rect::new(0.0, 0.0, 440.0, 440.0),
            columns: 4,
            scroll_rows: 1,
        };

        assert_eq!(
            prioritized_icon_indices(grid, 40),
            (4..24).collect::<Vec<_>>()
        );
    }

    #[test]
    fn filtered_results_use_the_same_visible_first_prefetch_policy() {
        let grid = AppGrid {
            bounds: Rect::new(0.0, 0.0, 440.0, 220.0),
            columns: 4,
            scroll_rows: 1,
        };
        let filtered = [
            "calculator",
            "calendar",
            "camera",
            "capture",
            "catalog",
            "cava",
            "celluloid",
            "chat",
            "chromium",
            "clock",
            "color picker",
            "console",
            "contacts",
            "control center",
            "convert",
            "copyq",
            "cowsay",
            "cryptomator",
        ];

        let selected: Vec<_> = prioritized_icon_indices(grid, filtered.len())
            .into_iter()
            .map(|index| filtered[index])
            .collect();
        assert_eq!(selected, filtered[4..16]);
    }

    #[test]
    fn pending_icon_request_blocks_duplicates_and_allows_retry_after_clear() {
        let key = IconBitmapKey {
            desktop_entry: "org.example.App.desktop".into(),
            icon_name: "example".into(),
            width: 48,
            height: 48,
        };
        let pixels = HashMap::new();
        let failures = HashSet::new();
        let mut pending = HashMap::from([(key.clone(), 1)]);

        assert!(!should_submit_icon_request(
            &key, &pixels, &failures, &pending
        ));
        pending.remove(&key);

        assert!(should_submit_icon_request(
            &key, &pixels, &failures, &pending
        ));
    }

    #[test]
    fn pointer_mapping_uses_physical_scale_scroll_and_utf8_boundaries() {
        let input = LauncherSearchField::new(Rect::new(100.0, 20.0, 100.0, 42.0));
        let metrics = LineMetrics {
            ascender: 11.0,
            descender: -3.0,
            line_height: 14.0,
        };
        let scale = 2.0;
        let advances = [100.0, 120.0, 80.0];
        let text = "aé文";
        let viewport = input.scaled(scale).input_layout().viewport(metrics);
        let caret_width = InputViewport::caret_width(18.0 * scale);
        let scroll = viewport.scroll_offset(advances.iter().sum(), caret_width);
        let logical_pointer_x = (viewport.clip_bounds.x + 161.0 - scroll) / scale;

        assert_eq!(
            pointer_text_boundary_for(
                text,
                logical_pointer_x,
                input,
                scale,
                metrics,
                advances.iter().sum(),
                &advances,
            ),
            3,
        );
    }

    #[test]
    fn pointer_press_target_activates_the_full_input_but_ignores_the_rest_of_the_panel() {
        let input = LauncherSearchField::new(Rect::new(100.0, 20.0, 100.0, 42.0));
        let editor = input.input_layout().text_bounds();
        assert_eq!(
            pointer_press_target(false, input, editor.x, editor.y),
            PointerPressTarget::Dismiss
        );
        assert_eq!(
            pointer_press_target(true, input, input.bounds.x, input.bounds.y),
            PointerPressTarget::Editor
        );
        assert_eq!(
            pointer_press_target(true, input, editor.x, editor.y),
            PointerPressTarget::Editor
        );
        assert_eq!(
            pointer_press_target(true, input, input.bounds.x - 1.0, input.bounds.y),
            PointerPressTarget::Ignore
        );
    }

    #[test]
    fn pointer_mapping_clamps_input_icon_and_padding_to_the_editable_viewport() {
        let input = LauncherSearchField::new(Rect::new(100.0, 20.0, 100.0, 42.0));
        let metrics = LineMetrics {
            ascender: 11.0,
            descender: -3.0,
            line_height: 14.0,
        };
        let advances = [10.0, 10.0];

        assert_eq!(
            pointer_text_boundary_for("ab", input.bounds.x, input, 1.0, metrics, 20.0, &advances),
            0
        );
        assert_eq!(
            pointer_text_boundary_for(
                "ab",
                input.bounds.x + input.bounds.width,
                input,
                1.0,
                metrics,
                20.0,
                &advances,
            ),
            2
        );
    }

    #[test]
    fn pointer_drag_stops_after_leave_or_left_button_release() {
        let mut drag = PointerDrag::default();
        assert_eq!(drag.motion_boundary(Some(3)), None);

        drag.begin();
        assert_eq!(drag.motion_boundary(Some(3)), Some(3));
        drag.end(); // wl_pointer.leave
        assert_eq!(drag.motion_boundary(Some(6)), None);

        drag.begin();
        drag.end(); // wl_pointer.button release
        assert_eq!(drag.motion_boundary(Some(6)), None);
    }

    #[test]
    fn multi_click_count_advances_only_for_nearby_presses() {
        let previous = Some(PointerClick {
            time_millis: 100,
            x: 20,
            y: 30,
            count: 1,
        });

        assert_eq!(next_click_count(previous, 500, 24, 26), 2);
        assert_eq!(next_click_count(previous, 501, 20, 30), 1);
        assert_eq!(next_click_count(previous, 300, 25, 30), 1);
        assert_eq!(next_click_count(None, 200, 20, 30), 1);
    }

    #[test]
    fn third_nearby_press_selects_all_input_text() {
        let mut query = TextInput::default();
        assert!(query.insert("first second"));
        let first = PointerClick {
            time_millis: 100,
            x: 20,
            y: 30,
            count: 1,
        };
        let second = PointerClick {
            time_millis: 200,
            x: 22,
            y: 28,
            count: next_click_count(Some(first), 200, 22, 28),
        };

        assert_eq!(second.count, 2);
        assert_eq!(next_click_count(Some(second), 300, 24, 26), 3);
        assert!(query.apply(EditAction::SelectAll));
        assert_eq!(query.selected_text(), Some("first second"));

        let mut empty_query = TextInput::default();
        assert!(!empty_query.apply(EditAction::SelectAll));
    }

    #[test]
    fn pointer_enter_serial_is_available_only_while_the_pointer_is_focused() {
        let mut app = App::new();
        app.selection_serial = Some(SelectionSerial::Pointer(42));

        // SAFETY: The callbacks receive a valid mutable App pointer and no Wayland proxy is used
        // because the optional cursor-shape device is absent.
        unsafe {
            pointer_enter(
                (&mut app as *mut App).cast(),
                ptr::null_mut(),
                77,
                ptr::null_mut(),
                256,
                512,
            );
        }
        assert_eq!(app.pointer_enter_serial, Some(77));
        assert_eq!((app.pointer_x, app.pointer_y), (1, 2));

        // SAFETY: As above; leaving must invalidate the serial needed for cursor changes.
        unsafe {
            pointer_leave(
                (&mut app as *mut App).cast(),
                ptr::null_mut(),
                77,
                ptr::null_mut(),
            );
        }
        assert_eq!(app.pointer_enter_serial, None);
        assert_eq!(app.selection_serial, None);
    }

    #[test]
    fn grid_navigation_moves_between_adjacent_apps_across_populated_rows() {
        assert_eq!(move_grid_selection(0, 6, 4, GridDirection::Left), None);
        assert_eq!(move_grid_selection(1, 6, 4, GridDirection::Left), Some(0));
        assert_eq!(move_grid_selection(4, 6, 4, GridDirection::Left), Some(3));
        assert_eq!(move_grid_selection(5, 6, 4, GridDirection::Left), Some(4));
        assert_eq!(move_grid_selection(0, 6, 4, GridDirection::Right), Some(1));
        assert_eq!(move_grid_selection(3, 6, 4, GridDirection::Right), Some(4));
        assert_eq!(move_grid_selection(4, 6, 4, GridDirection::Right), Some(5));
        assert_eq!(move_grid_selection(5, 6, 4, GridDirection::Right), None);
        assert_eq!(move_grid_selection(5, 6, 4, GridDirection::Up), Some(1));
        assert_eq!(move_grid_selection(2, 6, 4, GridDirection::Down), Some(5));
        assert_eq!(move_grid_selection(1, 6, 4, GridDirection::Up), Some(0));
        assert_eq!(move_grid_selection(0, 0, 4, GridDirection::Down), None);
    }

    #[test]
    fn grid_navigation_handles_partial_final_rows() {
        assert_eq!(move_grid_selection(4, 7, 4, GridDirection::Left), Some(3));
        assert_eq!(move_grid_selection(6, 7, 4, GridDirection::Left), Some(5));
        assert_eq!(move_grid_selection(6, 7, 4, GridDirection::Right), None);
        assert_eq!(move_grid_selection(2, 7, 4, GridDirection::Down), Some(6));
        assert_eq!(move_grid_selection(3, 7, 4, GridDirection::Down), Some(6));
        assert_eq!(move_grid_selection(6, 7, 4, GridDirection::Up), Some(2));
        assert_eq!(move_grid_selection(1, 7, 4, GridDirection::Up), Some(0));
        assert_eq!(move_grid_selection(6, 7, 4, GridDirection::Down), None);
    }
}
