use super::{AppGrid, theme};
use crate::shared::ui::input::{InputInsets, InputLayout};
use crate::shared::ui::{Border, CornerRadii, InputViewport, LineMetrics, Rect, RoundedRect};

/// Launcher-owned visual composition around the reusable editable text core.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LauncherSearchField {
    pub bounds: Rect,
    radius: f32,
}

impl LauncherSearchField {
    pub const fn new(bounds: Rect) -> Self {
        Self {
            bounds,
            radius: theme::INPUT_RADIUS,
        }
    }

    pub fn rounded_rect(self) -> RoundedRect {
        let mut rounded_rect = RoundedRect::new(
            self.bounds,
            CornerRadii::all(self.radius),
            theme::INPUT_BACKGROUND,
        );
        rounded_rect.border = Some(Border {
            width: theme::INPUT_BORDER_WIDTH,
            color: theme::INPUT_BORDER,
        });
        rounded_rect
    }

    pub const fn input_layout(self) -> InputLayout {
        InputLayout::new(
            self.bounds,
            InputInsets::new(theme::INPUT_TEXT_INSET, 0.0, theme::INPUT_ICON_INSET, 0.0),
        )
    }

    /// The single source of editable search geometry for rendering and input mapping.
    pub(crate) fn viewport(self, metrics: LineMetrics) -> InputViewport {
        self.input_layout().viewport(metrics)
    }
}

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

    /// Places the launcher-owned search field within this panel.
    pub(crate) fn search_input(self, output_width: i32, output_height: i32) -> LauncherSearchField {
        let panel = self.rounded_rect(output_width, output_height);
        LauncherSearchField::new(Rect::new(
            panel.bounds.x + theme::LAUNCHER_OUTER_SPACING,
            panel.bounds.y + theme::LAUNCHER_OUTER_SPACING,
            panel.bounds.width - theme::LAUNCHER_OUTER_SPACING * 2.0,
            theme::INPUT_HEIGHT,
        ))
    }

    pub fn app_grid(self, output_width: i32, output_height: i32, scroll_rows: usize) -> AppGrid {
        let panel = self.rounded_rect(output_width, output_height);
        let input = self.search_input(output_width, output_height);
        let grid_width = theme::APP_GRID_CELL_HEIGHT * theme::APP_GRID_COLUMNS as f32;
        AppGrid {
            bounds: Rect::new(
                panel.bounds.x + (panel.bounds.width - grid_width) * 0.5,
                input.bounds.y + input.bounds.height + theme::LAUNCHER_SECTION_GAP,
                grid_width,
                theme::APP_GRID_CELL_HEIGHT * theme::APP_GRID_ROWS as f32,
            ),
            columns: theme::APP_GRID_COLUMNS,
            scroll_rows,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Border, CornerRadii, LauncherSearchField, Panel, Rect, theme};
    use crate::shared::ui::LineMetrics;

    #[test]
    fn launcher_is_centered_and_excludes_its_right_edge() {
        let panel = Panel::launcher();
        let rounded_rect = panel.rounded_rect(1920, 1080);
        let rect = rounded_rect.bounds;
        assert_eq!(rect.x, 716.0);
        assert_eq!(rect.y, 266.0);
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
    fn launcher_geometry_centers_the_110px_cell_grid() {
        let panel = Panel::launcher();
        let panel_bounds = panel.rounded_rect(1920, 1080).bounds;
        let input = panel.search_input(1920, 1080);
        let grid = panel.app_grid(1920, 1080, 0);

        assert_eq!(panel_bounds, Rect::new(716.0, 266.0, 488.0, 548.0));
        assert_eq!(input.bounds, Rect::new(740.0, 290.0, 440.0, 42.0));
        assert_eq!(grid.bounds, Rect::new(740.0, 350.0, 440.0, 440.0));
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
            grid.bounds.x + grid.bounds.width * 0.5,
            panel_bounds.x + panel_bounds.width * 0.5
        );
        assert_eq!(grid.cell(0).width, 110.0);
        assert_eq!(grid.cell(0).height, 110.0);
        assert_eq!(grid.visible_rows(), theme::APP_GRID_ROWS);
    }

    #[test]
    fn launcher_search_field_keeps_its_existing_visual_design() {
        let field = LauncherSearchField::new(Rect::new(32.0, 302.0, 424.0, 42.0));
        let visual = field.rounded_rect();

        assert_eq!(visual.fill, theme::INPUT_BACKGROUND);
        assert_eq!(visual.radii, CornerRadii::all(theme::INPUT_RADIUS));
        assert_eq!(
            visual.border,
            Some(Border {
                width: theme::INPUT_BORDER_WIDTH,
                color: theme::INPUT_BORDER,
            })
        );
        assert_eq!(
            field.input_layout().text_bounds(),
            Rect::new(70.0, 302.0, 372.0, 42.0)
        );
        assert_eq!(
            field
                .input_layout()
                .viewport(LineMetrics {
                    ascender: 11.0,
                    descender: -3.0,
                    line_height: 18.0,
                })
                .clip_bounds,
            Rect::new(70.0, 302.0, 372.0, 42.0)
        );
    }

    #[test]
    fn supplied_line_metrics_keep_icon_and_text_centered_with_the_existing_gap() {
        let field = LauncherSearchField::new(Rect::new(32.0, 302.0, 424.0, 42.0));
        let viewport = field.viewport(LineMetrics {
            ascender: 15.0,
            descender: -4.0,
            line_height: 19.0,
        });
        let icon_bounds = Rect::new(
            field.bounds.x + theme::INPUT_ICON_INSET,
            field.bounds.y + (field.bounds.height - theme::INPUT_ICON_SIZE) * 0.5,
            theme::INPUT_ICON_SIZE,
            theme::INPUT_ICON_SIZE,
        );

        assert!(
            (viewport.line_bounds.y + viewport.line_bounds.height * 0.5
                - (field.bounds.y + field.bounds.height * 0.5))
                .abs()
                <= 0.5
        );
        assert_eq!(
            icon_bounds.y + icon_bounds.height * 0.5,
            field.bounds.y + field.bounds.height * 0.5
        );
        assert_eq!(
            viewport.clip_bounds.x - (icon_bounds.x + icon_bounds.width),
            theme::INPUT_TEXT_GAP_AFTER_ICON
        );
    }
}
