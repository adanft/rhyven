use super::theme::Colors;
use super::{AppGrid, theme};
use crate::shared::ui::input::{InputInsets, InputLayout};
use crate::shared::ui::{Color, CornerRadii, InputViewport, LineMetrics, Rect, RoundedRect};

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

    /// A fill and nothing else. The field is a well sunk into the panel, and a well is read from
    /// the tone inside it; an outline on top would be the same statement made twice, in a colour
    /// strong enough to make the field compete with the grid it is there to filter.
    pub fn rounded_rect(self, colors: Colors) -> RoundedRect {
        RoundedRect::new(
            self.bounds,
            CornerRadii::all(self.radius),
            colors.input_background,
        )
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
        // The rounded shape, not the plain rect: a press in a corner that the radius carves away
        // lands outside the panel, and testing the bounding box instead would swallow it. The
        // fill is irrelevant to containment, which is why hit testing needs no palette.
        RoundedRect::new(
            self.bounds(output_width, output_height),
            CornerRadii::all(self.radius),
            Color::TRANSPARENT,
        )
        .contains(x as f32, y as f32)
    }

    /// Where the panel sits, with no opinion about how it is painted.
    ///
    /// Split from [`Self::rounded_rect`] because hit testing and panel clipping want geometry and
    /// nothing else. Asking them for a colour would make them depend on a palette to answer a
    /// question that has never involved one.
    pub fn bounds(self, output_width: i32, output_height: i32) -> Rect {
        let available_width =
            (output_width.max(0) as f32 - theme::PANEL_OUTPUT_MARGIN * 2.0).max(0.0);
        let available_height =
            (output_height.max(0) as f32 - theme::PANEL_OUTPUT_MARGIN * 2.0).max(0.0);
        Rect::centered(
            output_width.max(0) as f32,
            output_height.max(0) as f32,
            (self.width as f32).min(available_width),
            (self.height as f32).min(available_height),
        )
    }

    fn grid_dimensions(self, output_width: i32, output_height: i32) -> (usize, usize) {
        let panel = self.bounds(output_width, output_height);
        let content_width = (panel.width - theme::LAUNCHER_OUTER_SPACING * 2.0).max(0.0);
        let content_height = (panel.height
            - theme::LAUNCHER_OUTER_SPACING * 2.0
            - theme::INPUT_HEIGHT
            - theme::LAUNCHER_SECTION_GAP)
            .max(0.0);
        let columns = ((content_width / theme::APP_GRID_CELL_HEIGHT).floor() as usize)
            .clamp(1, theme::APP_GRID_COLUMNS);
        let rows = ((content_height / theme::APP_GRID_CELL_HEIGHT).floor() as usize)
            .clamp(1, theme::APP_GRID_ROWS);
        (columns, rows)
    }

    pub fn rounded_rect(
        self,
        output_width: i32,
        output_height: i32,
        colors: Colors,
    ) -> RoundedRect {
        RoundedRect::new(
            self.bounds(output_width, output_height),
            CornerRadii::all(self.radius),
            colors.panel_background,
        )
    }

    /// Places the launcher-owned search field within this panel.
    pub(crate) fn search_input(self, output_width: i32, output_height: i32) -> LauncherSearchField {
        let panel = self.bounds(output_width, output_height);
        let (columns, _) = self.grid_dimensions(output_width, output_height);
        let width = theme::APP_GRID_CELL_HEIGHT * columns as f32;
        LauncherSearchField::new(Rect::new(
            panel.x + (panel.width - width) * 0.5,
            panel.y + theme::LAUNCHER_OUTER_SPACING,
            width,
            theme::INPUT_HEIGHT,
        ))
    }

    pub fn app_grid(self, output_width: i32, output_height: i32, scroll_rows: usize) -> AppGrid {
        let panel = self.bounds(output_width, output_height);
        let input = self.search_input(output_width, output_height);
        let (columns, rows) = self.grid_dimensions(output_width, output_height);
        let grid_width = theme::APP_GRID_CELL_HEIGHT * columns as f32;
        AppGrid {
            bounds: Rect::new(
                panel.x + (panel.width - grid_width) * 0.5,
                input.bounds.y + input.bounds.height + theme::LAUNCHER_SECTION_GAP,
                grid_width,
                theme::APP_GRID_CELL_HEIGHT * rows as f32,
            ),
            columns,
            scroll_rows,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::theme::Theme;

    /// The default palette, resolved once for every test that asserts against a colour.
    const COLORS: super::Colors = super::Colors::resolve(&Theme::DEFAULT.palette);
    use super::{CornerRadii, LauncherSearchField, Panel, Rect, theme};
    use crate::shared::ui::LineMetrics;

    #[test]
    fn launcher_is_centered_and_excludes_its_right_edge() {
        let panel = Panel::launcher();
        let rounded_rect = panel.rounded_rect(1920, 1080, COLORS);
        let rect = rounded_rect.bounds;
        assert_eq!(rect.x, 722.0);
        assert_eq!(rect.y, 272.0);
        assert_eq!(rounded_rect.radii, CornerRadii::all(theme::PANEL_RADIUS));
        assert_eq!(rounded_rect.fill, COLORS.panel_background);
        // No outline. The panel is the deepest surface in the shell and sits on the wallpaper;
        // what separates it from what is behind it is that depth, not a line drawn around it.
        assert_eq!(rounded_rect.border, None);
        assert!(!panel.contains(1920, 1080, 722, 272));
        assert!(panel.contains(1920, 1080, 740, 283));
        assert!(panel.contains(1920, 1080, 1180, 796));
        assert!(!panel.contains(1920, 1080, 1204, 797));
    }

    #[test]
    fn launcher_geometry_centers_the_110px_cell_grid() {
        let panel = Panel::launcher();
        let panel_bounds = panel.bounds(1920, 1080);
        let input = panel.search_input(1920, 1080);
        let grid = panel.app_grid(1920, 1080, 0);

        assert_eq!(panel_bounds, Rect::new(722.0, 272.0, 476.0, 536.0));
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
    fn launcher_derives_one_to_three_columns_from_narrow_outputs() {
        let panel = Panel::launcher();

        for (output_width, expected_panel_width, expected_columns) in
            [(274, 146.0, 1), (384, 256.0, 2), (494, 366.0, 3)]
        {
            let bounds = panel.bounds(output_width, 720);
            let input = panel.search_input(output_width, 720);
            let grid = panel.app_grid(output_width, 720, 0);

            assert_eq!(bounds, Rect::new(64.0, 92.0, expected_panel_width, 536.0));
            assert_eq!(grid.columns, expected_columns);
            assert_eq!(grid.bounds.width, expected_columns as f32 * 110.0);
            assert_eq!(input.bounds.width, grid.bounds.width);
            assert_eq!(input.bounds.x, grid.bounds.x);
        }
    }

    #[test]
    fn short_output_reduces_visible_rows_and_scroll_range() {
        let panel = Panel::launcher();
        let bounds = panel.bounds(1280, 444);
        let grid = panel.app_grid(1280, 444, 0);

        assert_eq!(bounds, Rect::new(402.0, 64.0, 476.0, 316.0));
        assert_eq!(grid.columns, 4);
        assert_eq!(grid.visible_rows(), 2);
        assert_eq!(grid.max_scroll_rows(12), 1);
        assert_eq!(
            grid.bounds.y + grid.bounds.height,
            bounds.y + bounds.height - 18.0
        );
    }

    #[test]
    fn minimal_supported_output_fits_one_complete_cell_inside_safe_margins() {
        let panel = Panel::launcher();
        let bounds = panel.bounds(274, 334);
        let input = panel.search_input(274, 334);
        let grid = panel.app_grid(274, 334, 0);

        assert_eq!(bounds, Rect::new(64.0, 64.0, 146.0, 206.0));
        assert_eq!(input.bounds, Rect::new(82.0, 82.0, 110.0, 42.0));
        assert_eq!(grid.bounds, Rect::new(82.0, 142.0, 110.0, 110.0));
        assert_eq!(grid.columns, 1);
        assert_eq!(grid.visible_rows(), 1);
    }

    #[test]
    fn adaptive_grid_hit_testing_uses_the_derived_columns() {
        let grid = Panel::launcher().app_grid(384, 720, 0);
        let second = grid.card(1);

        assert_eq!(grid.columns, 2);
        assert_eq!(
            grid.hit(
                second.x + second.width * 0.5,
                second.y + second.height * 0.5,
                3,
            ),
            Some(1)
        );
        assert_eq!(grid.hit(grid.bounds.x - 1.0, grid.bounds.y, 3), None);
    }

    #[test]
    fn launcher_search_field_keeps_its_existing_visual_design() {
        let field = LauncherSearchField::new(Rect::new(32.0, 302.0, 424.0, 42.0));
        let visual = field.rounded_rect(COLORS);

        assert_eq!(visual.fill, COLORS.input_background);
        assert_eq!(visual.radii, CornerRadii::all(theme::INPUT_RADIUS));
        // A well says what it is with its fill. An outline on top would repeat that in a tone
        // strong enough to make the field compete with the grid it exists to filter.
        assert_eq!(visual.border, None);
        assert_eq!(
            field.input_layout().text_bounds(),
            Rect::new(72.0, 302.0, 368.0, 42.0)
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
            Rect::new(72.0, 302.0, 368.0, 42.0)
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
        // The text starts at the end of the icon's slot, not at the end of the glyph. The slot is
        // the wider of the two, so the gap is whatever the glyph left unused inside it — which is
        // the point: a narrower magnifier must not drag the placeholder left with it.
        assert_eq!(
            viewport.clip_bounds.x - (icon_bounds.x + icon_bounds.width),
            theme::INPUT_ICON_SLOT_WIDTH - theme::INPUT_ICON_SIZE
        );
    }
}
