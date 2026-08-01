//! Launcher grid navigation rules independent of Wayland callbacks.

use super::*;
use crate::features::launcher::ui::AppGrid;
#[derive(Clone, Copy)]
pub(super) enum GridDirection {
    Left,
    Right,
    Up,
    Down,
}

pub(super) fn move_grid_selection(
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

impl App {
    pub(super) fn update_hovered_app(&mut self) -> bool {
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
}

impl App {
    pub(super) fn app_grid(&self) -> AppGrid {
        self.panel
            .app_grid(self.width, self.height, self.app_scroll_rows)
    }
}

impl App {
    pub(super) fn reveal_selected_app(&mut self, count: usize) {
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
}

impl App {
    pub(super) fn scroll_app_grid(&mut self, rows: i32) -> bool {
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
}

impl App {
    pub(super) fn move_selected_app(&mut self, direction: GridDirection) -> bool {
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
}

impl App {
    pub(super) fn launch_selected_app(&mut self) -> bool {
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
}

impl App {
    pub(super) fn visible_apps(&self) -> Vec<&AppEntry> {
        self.apps
            .iter()
            .filter(|app| app.matches(self.query.text()))
            .collect()
    }
}
