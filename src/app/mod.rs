//! Application composition and Wayland event-loop ownership.
//!
//! The [`App`] is the single mutable owner on the Wayland event-loop thread.
//! Feature modules keep their state rules and protocol adapters cohesive while
//! this root retains construction, shutdown, and cross-feature orchestration.

mod clipboard;
mod icons;
mod input;
mod launcher;
mod scene;
mod wayland;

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
use crate::ui::{Panel, TextCursorMap, TextInput};
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, c_char, c_void};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr;
use std::time::{Duration, Instant};

const ICON_THEME_POLL_INTERVAL: Duration = Duration::from_secs(60);
use clipboard::{ClipboardOffer, ClipboardSource, SelectionSerial};
use input::{PointerClick, PointerDrag};
use wayland::{LAYER_LISTENER, Output, REGISTRY_LISTENER, SURFACE_LISTENER};

#[cfg(test)]
use crate::ui::AppGrid;
#[cfg(test)]
use clipboard::{MAX_CLIPBOARD_WRITES, preferred_clipboard_mime};
#[cfg(test)]
use icons::{prioritized_icon_indices, should_submit_icon_request};
#[cfg(test)]
use input::{
    PointerPressTarget, next_click_count, pointer_press_target, pointer_text_boundary_for,
};
#[cfg(test)]
use launcher::{GridDirection, move_grid_selection};
#[cfg(test)]
use wayland::WL_KEYBOARD_KEY_STATE_PRESSED;
#[cfg(test)]
use wayland::{keyboard_key, pointer_enter, pointer_leave};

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
    viewporter: *mut wp_viewporter,
    viewporter_name: Option<u32>,
    fractional_scale_manager: *mut wp_fractional_scale_manager_v1,
    fractional_scale_manager_name: Option<u32>,
    viewport: *mut wp_viewport,
    fractional_scale: *mut wp_fractional_scale_v1,
    preferred_fractional_scale: u32,
    surface_scale: wayland::SurfaceScale,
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
    frame_callback: *mut wl_callback,
    frame_ready: bool,
    dirty: bool,
    renderer: Option<Renderer>,
    panel: Panel,
    query: TextInput,
    cursor_map: Option<TextCursorMap>,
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
            if app.surface.is_null() {
                return Err("unable to create the layer-shell surface".into());
            }
            app.layer =
                layer_shell_get_surface(app.layer_shell, app.surface, app.layer_shell_version);
            if app.layer.is_null() {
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
            let app_data = (&mut app as *mut Self).cast();
            app.sync_fractional_surface(app_data);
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
            viewporter: ptr::null_mut(),
            viewporter_name: None,
            fractional_scale_manager: ptr::null_mut(),
            fractional_scale_manager_name: None,
            viewport: ptr::null_mut(),
            fractional_scale: ptr::null_mut(),
            preferred_fractional_scale: 120,
            surface_scale: wayland::SurfaceScale::Integer(1),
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
            frame_callback: ptr::null_mut(),
            frame_ready: true,
            dirty: false,
            renderer: None,
            panel: Panel::launcher(),
            query: TextInput::default(),
            cursor_map: None,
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

    fn clear_pointer_interaction(&mut self) -> bool {
        self.pointer_drag.end();
        self.pointer_enter_serial = None;
        self.previous_pointer_click = None;
        if matches!(self.selection_serial, Some(SelectionSerial::Pointer(_))) {
            self.selection_serial = None;
        }
        self.hovered_app.take().is_some()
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
            proxy_destroy(self.fractional_scale_manager.cast());
            proxy_destroy(self.viewporter.cast());
            proxy_destroy(self.layer_shell.cast());
            proxy_destroy(self.compositor.cast());
            proxy_destroy(self.registry.cast());
            if !self.display.is_null() {
                wl_display_disconnect(self.display);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        App, AppGrid, ClipboardOffer, ClipboardSource, GridDirection, MAX_CLIPBOARD_WRITES, Output,
        PointerClick, PointerDrag, PointerPressTarget, SelectionSerial,
        WL_KEYBOARD_KEY_STATE_PRESSED, keyboard_key, move_grid_selection, next_click_count,
        pointer_enter, pointer_leave, pointer_press_target, pointer_text_boundary_for,
        preferred_clipboard_mime, prioritized_icon_indices, should_submit_icon_request,
    };
    use crate::platform::clipboard::{ClipboardRead, ClipboardWrite};
    use crate::platform::icon::IconPixels;
    use crate::platform::icon_worker::{DecodedIcon, IconBitmapKey, IconRequest};
    use crate::platform::xkb::{KeyAction, KeyInput, KeyRepeat};
    use crate::ui::{
        EditAction, InputViewport, LauncherSearchField, LineMetrics, Rect, TextInput, TextMetrics,
    };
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
    fn output_global_removal_discards_membership_and_recomputes_integer_scale() {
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

        assert!(app.remove_output(11).is_some());

        assert_eq!(app.outputs.len(), 1);
        assert_eq!(app.entered_outputs, vec![10]);
        assert_eq!(app.preferred_scale(), 2);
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
        let metrics = TextMetrics {
            line: LineMetrics {
                ascender: 11.0,
                descender: -3.0,
                line_height: 14.0,
            },
            ink_top: -9.0,
            ink_height: 12.0,
        };
        let scale = 2.0;
        let advances = [100.0, 120.0, 80.0];
        let text = "aé文";
        let viewport = input.scaled(scale).input_layout().viewport(metrics.line);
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
        let metrics = TextMetrics {
            line: LineMetrics {
                ascender: 11.0,
                descender: -3.0,
                line_height: 14.0,
            },
            ink_top: -9.0,
            ink_height: 12.0,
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
    fn pointer_interaction_cleanup_ends_drag_and_revokes_pointer_authority() {
        let mut app = App::new();
        app.pointer_drag.begin();
        app.pointer_enter_serial = Some(77);
        app.previous_pointer_click = Some(PointerClick {
            time_millis: 100,
            x: 20,
            y: 30,
            count: 2,
        });
        app.hovered_app = Some(3);
        app.selection_serial = Some(SelectionSerial::Pointer(42));

        assert!(app.clear_pointer_interaction());

        assert_eq!(app.pointer_drag.motion_boundary(Some(6)), None);
        assert_eq!(app.pointer_enter_serial, None);
        assert!(app.previous_pointer_click.is_none());
        assert_eq!(app.hovered_app, None);
        assert_eq!(app.selection_serial, None);
    }

    #[test]
    fn pointer_interaction_cleanup_preserves_keyboard_selection_authority() {
        let mut app = App::new();
        app.selection_serial = Some(SelectionSerial::Keyboard(42));

        assert!(!app.clear_pointer_interaction());

        assert_eq!(app.selection_serial, Some(SelectionSerial::Keyboard(42)));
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
