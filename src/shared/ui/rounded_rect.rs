/// A logical rectangle in surface coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn centered(surface_width: f32, surface_height: f32, width: f32, height: f32) -> Self {
        Self::new(
            (surface_width - width) * 0.5,
            (surface_height - height) * 0.5,
            width,
            height,
        )
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }
}

/// RGBA color in straight-alpha form. The renderer converts it to premultiplied alpha.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub red: f32,
    pub green: f32,
    pub blue: f32,
    pub alpha: f32,
}

impl Color {
    pub const TRANSPARENT: Self = Self::rgba(0.0, 0.0, 0.0, 0.0);

    pub const fn srgb8(red: u8, green: u8, blue: u8) -> Self {
        Self::rgba(
            red as f32 / 255.0,
            green as f32 / 255.0,
            blue as f32 / 255.0,
            1.0,
        )
    }

    pub const fn rgba(red: f32, green: f32, blue: f32, alpha: f32) -> Self {
        Self {
            red,
            green,
            blue,
            alpha,
        }
    }

    /// The same color at a different opacity. Selection fills and scrims are the same role as
    /// the thing they tint, so re-typing the hex just to change alpha invites the two to drift.
    pub const fn with_alpha(self, alpha: f32) -> Self {
        Self { alpha, ..self }
    }

    fn sanitized(self) -> Self {
        Self::rgba(
            unit_component(self.red),
            unit_component(self.green),
            unit_component(self.blue),
            unit_component(self.alpha),
        )
    }
}

/// Corner radii ordered clockwise from top-left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CornerRadii {
    pub top_left: f32,
    pub top_right: f32,
    pub bottom_right: f32,
    pub bottom_left: f32,
}

impl CornerRadii {
    pub const fn all(radius: f32) -> Self {
        Self {
            top_left: radius,
            top_right: radius,
            bottom_right: radius,
            bottom_left: radius,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Border {
    pub width: f32,
    pub color: Color,
}

/// Reusable primitive for cards, buttons, inputs, menus, and panels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoundedRect {
    pub bounds: Rect,
    pub radii: CornerRadii,
    pub fill: Color,
    pub border: Option<Border>,
    /// Width in physical pixels of the shader's anti-aliased transition.
    pub softness: f32,
}

impl RoundedRect {
    pub const fn new(bounds: Rect, radii: CornerRadii, fill: Color) -> Self {
        Self {
            bounds,
            radii,
            fill,
            border: None,
            softness: 0.85,
        }
    }

    /// Converts logical layout coordinates into physical buffer coordinates.
    pub fn scaled(mut self, scale: f32) -> Self {
        let scale = non_negative_finite(scale);
        self.bounds.x *= scale;
        self.bounds.y *= scale;
        self.bounds.width *= scale;
        self.bounds.height *= scale;
        self.radii.top_left *= scale;
        self.radii.top_right *= scale;
        self.radii.bottom_right *= scale;
        self.radii.bottom_left *= scale;
        if let Some(border) = &mut self.border {
            border.width *= scale;
        }
        self.softness *= scale;
        self
    }

    /// Produces a renderer-safe shape while preserving valid input unchanged.
    pub fn sanitized(mut self) -> Self {
        self.bounds.x = finite_or_zero(self.bounds.x);
        self.bounds.y = finite_or_zero(self.bounds.y);
        self.bounds.width = non_negative_finite(self.bounds.width);
        self.bounds.height = non_negative_finite(self.bounds.height);
        let maximum_radius = self.bounds.width.min(self.bounds.height) * 0.5;
        self.radii.top_left = non_negative_finite(self.radii.top_left).min(maximum_radius);
        self.radii.top_right = non_negative_finite(self.radii.top_right).min(maximum_radius);
        self.radii.bottom_right = non_negative_finite(self.radii.bottom_right).min(maximum_radius);
        self.radii.bottom_left = non_negative_finite(self.radii.bottom_left).min(maximum_radius);
        self.fill = self.fill.sanitized();
        self.softness = non_negative_finite(self.softness).max(0.01);
        if let Some(border) = &mut self.border {
            border.width = non_negative_finite(border.width);
            border.color = border.color.sanitized();
        }
        self
    }

    /// Returns whether a point lies in the visible rounded shape, not only its bounds.
    pub fn contains(self, x: f32, y: f32) -> bool {
        let shape = self.sanitized();
        if !shape.bounds.contains(x, y) {
            return false;
        }
        let local_x = x - shape.bounds.x;
        let local_y = y - shape.bounds.y;
        if local_x < shape.radii.top_left && local_y < shape.radii.top_left {
            return inside_corner(
                local_x,
                local_y,
                shape.radii.top_left,
                shape.radii.top_left,
                shape.radii.top_left,
            );
        }
        if local_x > shape.bounds.width - shape.radii.top_right && local_y < shape.radii.top_right {
            return inside_corner(
                local_x,
                local_y,
                shape.bounds.width - shape.radii.top_right,
                shape.radii.top_right,
                shape.radii.top_right,
            );
        }
        if local_x > shape.bounds.width - shape.radii.bottom_right
            && local_y > shape.bounds.height - shape.radii.bottom_right
        {
            return inside_corner(
                local_x,
                local_y,
                shape.bounds.width - shape.radii.bottom_right,
                shape.bounds.height - shape.radii.bottom_right,
                shape.radii.bottom_right,
            );
        }
        if local_x < shape.radii.bottom_left
            && local_y > shape.bounds.height - shape.radii.bottom_left
        {
            return inside_corner(
                local_x,
                local_y,
                shape.radii.bottom_left,
                shape.bounds.height - shape.radii.bottom_left,
                shape.radii.bottom_left,
            );
        }
        true
    }
}

fn finite_or_zero(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

fn non_negative_finite(value: f32) -> f32 {
    finite_or_zero(value).max(0.0)
}

fn unit_component(value: f32) -> f32 {
    finite_or_zero(value).clamp(0.0, 1.0)
}

fn inside_corner(x: f32, y: f32, center_x: f32, center_y: f32, radius: f32) -> bool {
    let distance_x = x - center_x;
    let distance_y = y - center_y;
    distance_x.mul_add(distance_x, distance_y * distance_y) <= radius * radius
}

#[cfg(test)]
mod tests {
    use super::{Color, CornerRadii, Rect, RoundedRect};

    #[test]
    fn scaling_preserves_logical_shape_in_physical_pixels() {
        let mut rect = RoundedRect::new(
            Rect::new(10.0, 20.0, 30.0, 40.0),
            CornerRadii::all(5.0),
            Color::TRANSPARENT,
        );
        rect.softness = 1.0;
        let scaled = rect.scaled(2.0);

        assert_eq!(scaled.bounds, Rect::new(20.0, 40.0, 60.0, 80.0));
        assert_eq!(scaled.radii, CornerRadii::all(10.0));
        assert_eq!(scaled.softness, 2.0);
    }

    #[test]
    fn hit_testing_respects_rounded_corners_and_sanitizes_invalid_styles() {
        let mut rect = RoundedRect::new(
            Rect::new(10.0, 20.0, 100.0, 100.0),
            CornerRadii::all(20.0),
            Color::rgba(f32::NAN, 2.0, -1.0, 1.0),
        );
        rect.softness = -1.0;

        assert!(!rect.contains(10.0, 20.0));
        assert!(rect.contains(30.0, 20.0));
        let sanitized = rect.sanitized();
        assert_eq!(sanitized.fill, Color::rgba(0.0, 1.0, 0.0, 1.0));
        assert!(sanitized.softness > 0.0);
    }
}
