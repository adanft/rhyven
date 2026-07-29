use super::{Border, Color, CornerRadii, Rect, RoundedRect};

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
            width: 488,
            height: 548,
            radius: 12.0,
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
            Color::srgb8(0x18, 0x18, 0x25),
        );
        rounded_rect.border = Some(Border {
            width: 2.0,
            color: Color::srgb8(0x45, 0x47, 0x5a),
        });
        rounded_rect
    }
}

#[cfg(test)]
mod tests {
    use super::{Border, Color, CornerRadii, Panel};

    #[test]
    fn launcher_is_centered_and_excludes_its_right_edge() {
        let panel = Panel::launcher();
        let rounded_rect = panel.rounded_rect(1920, 1080);
        let rect = rounded_rect.bounds;
        assert_eq!(rect.x, 716.0);
        assert_eq!(rect.y, 266.0);
        assert_eq!(rounded_rect.radii, CornerRadii::all(12.0));
        assert_eq!(rounded_rect.fill, Color::srgb8(0x18, 0x18, 0x25));
        assert_eq!(
            rounded_rect.border,
            Some(Border {
                width: 2.0,
                color: Color::srgb8(0x45, 0x47, 0x5a),
            })
        );
        assert!(!panel.contains(1920, 1080, 716, 266));
        assert!(panel.contains(1920, 1080, 728, 266));
        assert!(panel.contains(1920, 1080, 1191, 813));
        assert!(!panel.contains(1920, 1080, 1204, 814));
    }
}
