//! Pointer hit-testing and selection gestures adapted to the generic text input.

use super::*;
use crate::features::launcher::ui::{LauncherSearchField, theme};
use crate::runtime::overlay::{SessionInputEvent, measure_text, text_metrics};
use crate::shared::ui::{
    FontStack, InputViewport, Text, TextCursorMap, TextMetrics, TextStyle, nearest_text_boundary,
};

pub(super) fn pointer_text_boundary_for(
    text: &str,
    logical_pointer_x: f32,
    input: LauncherSearchField,
    scale: f32,
    metrics: TextMetrics,
    caret_offset: f32,
    advances: &[f32],
) -> usize {
    let viewport = input.scaled(scale).input_layout().viewport(metrics.line);
    let scroll = viewport.scroll_offset(
        caret_offset,
        InputViewport::caret_width(theme::INPUT_TEXT_SIZE * scale),
    );
    let pointer_x = (logical_pointer_x * scale).clamp(
        viewport.clip_bounds.x,
        viewport.clip_bounds.x + viewport.clip_bounds.width,
    );
    let mut advances = advances.iter().copied();
    nearest_text_boundary(text, pointer_x - viewport.clip_bounds.x + scroll, |_| {
        advances.next().unwrap_or(0.0)
    })
}

fn pointer_text_boundary_from_map(
    cursor_map: &TextCursorMap,
    logical_pointer_x: f32,
    input: LauncherSearchField,
    scale: f32,
    metrics: TextMetrics,
    caret_offset: f32,
) -> Option<usize> {
    let viewport = input.scaled(scale).input_layout().viewport(metrics.line);
    let scroll = viewport.scroll_offset(
        caret_offset,
        InputViewport::caret_width(theme::INPUT_TEXT_SIZE * scale),
    );
    let pointer_x = (logical_pointer_x * scale).clamp(
        viewport.clip_bounds.x,
        viewport.clip_bounds.x + viewport.clip_bounds.width,
    );
    cursor_map.pointer_stop(pointer_x - viewport.clip_bounds.x + scroll)
}

impl App {
    pub(super) fn pointer_text_boundary(&mut self, pointer_x: i32) -> Option<usize> {
        let scale = self.surface_scale.factor();
        let view = self.launcher.view();
        let input =
            crate::features::launcher::ui::Panel::launcher().search_input(view.width, view.height);
        let text_size = theme::INPUT_TEXT_SIZE * scale;
        let renderer = self.renderer.as_mut()?;
        let metric_text = if view.query.text().is_empty() {
            "Search Apps"
        } else {
            view.query.text()
        };
        let metrics = match text_metrics(
            renderer,
            Text::new(
                metric_text,
                (0.0, 0.0),
                TextStyle::new(FontStack::UI, text_size, theme::INPUT_TEXT),
            ),
        ) {
            Ok(metrics) => metrics,
            Err(error) => {
                self.fail(format!("input text measurement failed: {error}"));
                return None;
            }
        };
        let text = view.query.text();
        let text_style = Text::new(
            "",
            (0.0, 0.0),
            TextStyle::new(FontStack::UI, text_size, theme::INPUT_TEXT),
        );
        let map_caret = view
            .cursor_map
            .and_then(|map| map.caret_x(view.query.cursor()));
        let caret_offset = match map_caret {
            Some(offset) => offset,
            None => {
                match measure_text(
                    renderer,
                    Text::new(text, text_style.baseline, text_style.style),
                ) {
                    Ok(width) => width,
                    Err(error) => {
                        self.fail(format!("text measurement failed: {error}"));
                        return None;
                    }
                }
            }
        };
        if let Some(cursor_map) = view.cursor_map {
            return pointer_text_boundary_from_map(
                cursor_map,
                pointer_x as f32,
                input,
                scale,
                metrics,
                caret_offset,
            );
        }
        let advances = match text
            .chars()
            .map(|character| {
                let mut utf8 = [0; 4];
                measure_text(
                    renderer,
                    Text::new(
                        character.encode_utf8(&mut utf8),
                        text_style.baseline,
                        text_style.style,
                    ),
                )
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
            pointer_x as f32,
            input,
            scale,
            metrics,
            caret_offset,
            &advances,
        ))
    }
}

impl App {
    pub(super) fn launcher_pointer_moved(&mut self, x: i32, y: i32) {
        let boundary = self.pointer_text_boundary(x);
        let output = self.launcher.handle(LauncherInput::PointerMoved {
            x,
            y,
            text_boundary: boundary,
        });
        self.apply_launcher_output(output);
    }

    pub(super) fn launcher_pointer_pressed(&mut self, time_millis: u32) {
        let (pointer_x, _) = self.launcher.pointer_position();
        let boundary = self.pointer_text_boundary(pointer_x);
        let output = self.launcher.handle(LauncherInput::PointerPressed {
            time_millis,
            text_boundary: boundary,
        });
        self.apply_launcher_output(output);
    }
}

impl App {
    pub(super) fn clear_keyboard_focus(&mut self) {
        if let Some(event) = self.session_input.keyboard_leave() {
            self.handle_session_input(event);
        }
    }
}

impl App {
    pub(super) fn apply_key_input(&mut self, input: KeyInput) -> bool {
        let output = self.launcher.handle(LauncherInput::Key(input));
        let changed = matches!(
            output.effect,
            crate::runtime::overlay::OverlayEffect::Redraw
        );
        self.apply_launcher_output(output);
        changed
    }

    pub(super) fn handle_session_input(&mut self, event: SessionInputEvent) {
        match event {
            SessionInputEvent::PointerMoved { x, y } => self.launcher_pointer_moved(x, y),
            SessionInputEvent::PointerLeft => {
                if self.clear_pointer_interaction() {
                    self.mark_dirty();
                }
            }
            SessionInputEvent::PointerPressed {
                serial,
                time_millis,
                ..
            } => {
                self.selection_serial = Some(SelectionSerial::Pointer(serial));
                self.launcher_pointer_pressed(time_millis);
            }
            SessionInputEvent::PointerReleased { .. } => {
                let output = self.launcher.handle(LauncherInput::PointerReleased);
                self.apply_launcher_output(output);
            }
            SessionInputEvent::PointerScrolled { rows } => {
                let output = self.launcher.handle(LauncherInput::PointerScroll { rows });
                self.apply_launcher_output(output);
            }
            SessionInputEvent::KeyboardFocused { serial } => {
                self.selection_serial = Some(SelectionSerial::Keyboard(serial));
                self.mark_dirty();
            }
            SessionInputEvent::KeyboardUnfocused => {
                if matches!(self.selection_serial, Some(SelectionSerial::Keyboard(_))) {
                    self.selection_serial = None;
                }
                self.mark_dirty();
            }
            SessionInputEvent::Key { serial, input, .. } => {
                if serial != 0 {
                    self.selection_serial = Some(SelectionSerial::Keyboard(serial));
                }
                self.apply_key_input(input);
            }
            SessionInputEvent::CaretVisibilityChanged => self.mark_dirty(),
        }
    }
}
