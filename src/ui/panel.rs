use super::{AppGrid, Border, CornerRadii, Rect, RoundedRect, SearchInput, theme};

/// Launcher-specific layout. It produces a generic UI primitive rather than renderer state.
#[derive(Debug, Clone, Copy)]
pub struct Panel {
    pub width: i32,
    pub height: i32,
    pub radius: f32,
}

impl Panel {
    pub const fn launcher() -> Self {
        Self {
            width: theme::PANEL_WIDTH,
            height: theme::PANEL_HEIGHT,
            radius: theme::PANEL_RADIUS,
        }
    }

    pub fn contains(self, output_width: i32, output_height: i32, x: i32, y: i32) -> bool {
        self.rounded_rect(output_width, output_height)
            .contains(x as f32, y as f32)
    }

    pub fn rounded_rect(self, output_width: i32, output_height: i32) -> RoundedRect {
        let mut rounded_rect = RoundedRect::new(
            Rect::centered(
                output_width as f32,
                output_height as f32,
                self.width as f32,
                self.height as f32,
            ),
            CornerRadii::all(self.radius),
            theme::PANEL_BACKGROUND,
        );
        rounded_rect.border = Some(Border {
            width: theme::PANEL_BORDER_WIDTH,
            color: theme::PANEL_BORDER,
        });
        rounded_rect
    }

    /// Places the launcher search field within this panel without coupling its visual model to panels.
    pub fn search_input(self, output_width: i32, output_height: i32) -> SearchInput {
        let panel = self.rounded_rect(output_width, output_height);
        SearchInput::new(Rect::new(
            panel.bounds.x + theme::LAUNCHER_OUTER_SPACING,
            panel.bounds.y + theme::LAUNCHER_OUTER_SPACING,
            panel.bounds.width - theme::LAUNCHER_OUTER_SPACING * 2.0,
            theme::INPUT_HEIGHT,
        ))
    }

    pub fn app_grid(self, output_width: i32, output_height: i32, scroll_rows: usize) -> AppGrid {
        let panel = self.rounded_rect(output_width, output_height);
        let input = self.search_input(output_width, output_height);
        AppGrid {
            bounds: Rect::new(
                panel.bounds.x + theme::LAUNCHER_OUTER_SPACING,
                input.bounds.y + input.bounds.height + theme::LAUNCHER_SECTION_GAP,
                panel.bounds.width - theme::LAUNCHER_OUTER_SPACING * 2.0,
                theme::APP_GRID_CELL_HEIGHT * theme::APP_GRID_ROWS as f32,
            ),
            columns: theme::APP_GRID_COLUMNS,
            scroll_rows,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Border, CornerRadii, Panel, Rect, theme};

    #[test]
    fn launcher_is_centered_and_excludes_its_right_edge() {
        let panel = Panel::launcher();
        let rounded_rect = panel.rounded_rect(1920, 1080);
        let rect = rounded_rect.bounds;
        assert_eq!(rect.x, 716.0);
        assert_eq!(rect.y, 263.0);
        assert_eq!(rounded_rect.radii, CornerRadii::all(theme::PANEL_RADIUS));
        assert_eq!(rounded_rect.fill, theme::PANEL_BACKGROUND);
        assert_eq!(
            rounded_rect.border,
            Some(Border {
                width: theme::PANEL_BORDER_WIDTH,
                color: theme::PANEL_BORDER,
            })
        );
        assert!(!panel.contains(1920, 1080, 716, 266));
        assert!(panel.contains(1920, 1080, 740, 283));
        assert!(panel.contains(1920, 1080, 1180, 796));
        assert!(!panel.contains(1920, 1080, 1204, 797));
    }

    #[test]
    fn launcher_geometry_keeps_uniform_spacing_and_full_grid() {
        let panel = Panel::launcher();
        let panel_bounds = panel.rounded_rect(1920, 1080).bounds;
        let input = panel.search_input(1920, 1080);
        let grid = panel.app_grid(1920, 1080, 0);

        assert_eq!(panel_bounds, Rect::new(716.0, 263.0, 488.0, 554.0));
        assert_eq!(input.bounds, Rect::new(740.0, 287.0, 440.0, 42.0));
        assert_eq!(grid.bounds, Rect::new(740.0, 353.0, 440.0, 440.0));
        assert_eq!(
            input.bounds.x - panel_bounds.x,
            theme::LAUNCHER_OUTER_SPACING
        );
        assert_eq!(
            panel_bounds.x + panel_bounds.width - (input.bounds.x + input.bounds.width),
            theme::LAUNCHER_OUTER_SPACING
        );
        assert_eq!(
            input.bounds.y - panel_bounds.y,
            theme::LAUNCHER_OUTER_SPACING
        );
        assert_eq!(
            grid.bounds.y - (input.bounds.y + input.bounds.height),
            theme::LAUNCHER_SECTION_GAP
        );
        assert_eq!(
            grid.bounds.x - panel_bounds.x,
            theme::LAUNCHER_OUTER_SPACING
        );
        assert_eq!(
            panel_bounds.x + panel_bounds.width - (grid.bounds.x + grid.bounds.width),
            theme::LAUNCHER_OUTER_SPACING
        );
        assert_eq!(
            panel_bounds.y + panel_bounds.height - (grid.bounds.y + grid.bounds.height),
            theme::LAUNCHER_OUTER_SPACING
        );
        assert_eq!(grid.visible_rows(), theme::APP_GRID_ROWS);
    }
}
