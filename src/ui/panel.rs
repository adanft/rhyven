use super::{Border, CornerRadii, Rect, RoundedRect, SearchInput, theme};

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
            panel.bounds.x + theme::INPUT_HORIZONTAL_INSET,
            panel.bounds.y + theme::INPUT_TOP_INSET,
            panel.bounds.width - theme::INPUT_HORIZONTAL_INSET * 2.0,
            theme::INPUT_HEIGHT,
        ))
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
        assert!(panel.contains(1920, 1080, 740, 266));
        assert!(panel.contains(1920, 1080, 1180, 813));
        assert!(!panel.contains(1920, 1080, 1204, 814));
    }

    #[test]
    fn launcher_search_input_is_inset_near_the_panel_top() {
        let input = Panel::launcher().search_input(1920, 1080);

        assert_eq!(
            input.bounds,
            Rect::new(
                716.0 + theme::INPUT_HORIZONTAL_INSET,
                266.0 + theme::INPUT_TOP_INSET,
                theme::PANEL_WIDTH as f32 - theme::INPUT_HORIZONTAL_INSET * 2.0,
                theme::INPUT_HEIGHT,
            )
        );
    }
}
