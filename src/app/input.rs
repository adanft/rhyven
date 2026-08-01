//! Pointer hit-testing and selection gestures adapted to the generic text input.

use super::*;
use crate::app::launcher::GridDirection;
use crate::ui::{EditAction, FontFamily, Text};
use crate::ui::{
    InputViewport, LauncherSearchField, TextCursorMap, TextMetrics, nearest_text_boundary, theme,
};

const DOUBLE_CLICK_INTERVAL_MILLIS: u32 = 400;
const DOUBLE_CLICK_DISTANCE: i32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PointerPressTarget {
    Dismiss,
    Editor,
    Ignore,
}

pub(super) fn pointer_press_target(
    in_panel: bool,
    input: LauncherSearchField,
    x: f32,
    y: f32,
) -> PointerPressTarget {
    if !in_panel {
        PointerPressTarget::Dismiss
    } else if input.bounds.contains(x, y) {
        PointerPressTarget::Editor
    } else {
        PointerPressTarget::Ignore
    }
}

#[derive(Debug, Default)]
pub(super) struct PointerDrag {
    pub(super) active: bool,
}
impl PointerDrag {
    pub(super) fn begin(&mut self) {
        self.active = true;
    }
    pub(super) fn motion_boundary(&self, boundary: Option<usize>) -> Option<usize> {
        self.active.then_some(boundary).flatten()
    }
    pub(super) fn end(&mut self) {
        self.active = false;
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct PointerClick {
    pub(super) time_millis: u32,
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) count: u8,
}
pub(super) fn next_click_count(
    previous: Option<PointerClick>,
    time_millis: u32,
    x: i32,
    y: i32,
) -> u8 {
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
    pub(super) fn pointer_text_boundary(&mut self) -> Option<usize> {
        let scale = self.surface_scale.factor();
        let input = self.panel.search_input(self.width, self.height);
        let text_size = theme::INPUT_TEXT_SIZE * scale;
        let renderer = self.renderer.as_mut()?;
        let metric_text = if self.query.text().is_empty() {
            "Search Apps"
        } else {
            self.query.text()
        };
        let metrics = match renderer.text_metrics(Text::new(
            metric_text,
            FontFamily::SfProDisplayMedium,
            (0.0, 0.0),
            text_size,
            theme::INPUT_TEXT,
        )) {
            Ok(metrics) => metrics,
            Err(error) => {
                self.fail(format!("input text measurement failed: {error}"));
                return None;
            }
        };
        let text = self.query.text();
        let text_style = Text::new(
            "",
            FontFamily::SfProDisplayMedium,
            (0.0, 0.0),
            text_size,
            theme::INPUT_TEXT,
        );
        let map_caret = self
            .cursor_map
            .as_ref()
            .filter(|map| map.valid_for(text, self.query.revision()))
            .and_then(|map| map.caret_x(self.query.cursor()));
        let caret_offset = match map_caret {
            Some(offset) => offset,
            None => match renderer.measure_text(Text::new(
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
            },
        };
        if let Some(cursor_map) = self
            .cursor_map
            .as_ref()
            .filter(|map| map.valid_for(text, self.query.revision()))
        {
            return pointer_text_boundary_from_map(
                cursor_map,
                self.pointer_x as f32,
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

impl App {
    pub(super) fn pointer_motion(&mut self) {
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
}

impl App {
    pub(super) fn pointer_press(&mut self, time_millis: u32) {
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
                self.query
                    .select_word_at_with_cursor_map(boundary, self.cursor_map.as_ref())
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
}

impl App {
    pub(super) fn clear_keyboard_focus(&mut self) {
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
}

impl App {
    pub(super) fn apply_key_action(&mut self, action: KeyAction) -> bool {
        match action {
            KeyAction::Dismiss => {
                self.running = false;
                self.input_timing.stop_repeat();
                false
            }
            KeyAction::Backspace { by_word } => self
                .query
                .apply_with_cursor_map(EditAction::Backspace { by_word }, self.cursor_map.as_ref()),
            KeyAction::Delete { by_word } => self
                .query
                .apply_with_cursor_map(EditAction::Delete { by_word }, self.cursor_map.as_ref()),
            KeyAction::Left { extend, by_word } => {
                let changed = self.query.apply_with_cursor_map(
                    EditAction::MoveLeft { extend, by_word },
                    self.cursor_map.as_ref(),
                );
                if changed {
                    changed
                } else {
                    self.move_selected_app(GridDirection::Left)
                }
            }
            KeyAction::Right { extend, by_word } => {
                let changed = self.query.apply_with_cursor_map(
                    EditAction::MoveRight { extend, by_word },
                    self.cursor_map.as_ref(),
                );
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
}

impl App {
    pub(super) fn apply_key_input(&mut self, input: KeyInput, reset_caret: bool) -> bool {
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
}
