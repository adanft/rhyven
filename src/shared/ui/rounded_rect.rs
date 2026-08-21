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

    /// The baseline that visually centres one line of UI text of `size` in this rect.
    ///
    /// A line reads centred when its cap band sits mid-rect, which puts the baseline half a
    /// cap below the middle — and a cap is close enough to 0.7 em across the text faces this
    /// shell ships. One rule here instead of a magic `* 0.35` at every call site, so every
    /// centred line in the shell is centred the same way.
    pub fn text_baseline(self, size: f32) -> f32 {
        self.y + (self.height + size * 0.7) * 0.5
    }

    /// The baseline that visually centres one symbol glyph of `size` in this rect.
    ///
    /// Measured, not derived: the symbols face carries line metrics far taller than its ink,
    /// so the text rule lands a glyph visibly low. The factor was read off a screenshot with
    /// a ruler — the only authority a visual centre answers to.
    pub fn glyph_baseline(self, size: f32) -> f32 {
        self.y + (self.height + size * 0.55) * 0.5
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

    /// The same color dimmed by a factor of its own current alpha, rather than replaced by one.
    /// Correct even for a role that is not fully opaque to begin with — `with_alpha` would
    /// silently overwrite that instead of scaling it.
    pub const fn multiplied_alpha(self, factor: f32) -> Self {
        self.with_alpha(self.alpha * factor)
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

/// Another rounded rectangle a shape is confined to, the way `overflow: hidden` confines a
/// child to its parent. Only what falls inside is drawn, so a square-edged shape can end flush
/// against a curve without having to be given that curve itself.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clip {
    pub bounds: Rect,
    pub radii: CornerRadii,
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
    /// Confines the shape to another rounded rectangle. `None` draws it whole.
    pub clip: Option<Clip>,
}

impl RoundedRect {
    pub const fn new(bounds: Rect, radii: CornerRadii, fill: Color) -> Self {
        Self {
            bounds,
            radii,
            fill,
            border: None,
            softness: 0.85,
            clip: None,
        }
    }

    /// The same shape, confined to `clip`.
    pub const fn clipped(mut self, clip: Clip) -> Self {
        self.clip = Some(clip);
        self
    }

    /// The region inside this shape's border: what CSS calls the padding box, and what
    /// `overflow: hidden` confines children to.
    ///
    /// Derived from the border rather than restated, because the shader draws the border inside
    /// the bounds by exactly this much. A child clipped to the bounds instead would paint over
    /// the outline it is supposed to sit within.
    pub fn content_clip(self) -> Clip {
        let inset = self
            .border
            .map_or(0.0, |border| non_negative_finite(border.width));
        Clip {
            bounds: Rect::new(
                self.bounds.x + inset,
                self.bounds.y + inset,
                (self.bounds.width - inset * 2.0).max(0.0),
                (self.bounds.height - inset * 2.0).max(0.0),
            ),
            radii: CornerRadii {
                top_left: (self.radii.top_left - inset).max(0.0),
                top_right: (self.radii.top_right - inset).max(0.0),
                bottom_right: (self.radii.bottom_right - inset).max(0.0),
                bottom_left: (self.radii.bottom_left - inset).max(0.0),
            },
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
        if let Some(clip) = &mut self.clip {
            clip.bounds.x *= scale;
            clip.bounds.y *= scale;
            clip.bounds.width *= scale;
            clip.bounds.height *= scale;
            clip.radii.top_left *= scale;
            clip.radii.top_right *= scale;
            clip.radii.bottom_right *= scale;
            clip.radii.bottom_left *= scale;
        }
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
        if let Some(clip) = &mut self.clip {
            clip.bounds.x = finite_or_zero(clip.bounds.x);
            clip.bounds.y = finite_or_zero(clip.bounds.y);
            clip.bounds.width = non_negative_finite(clip.bounds.width);
            clip.bounds.height = non_negative_finite(clip.bounds.height);
            let maximum = clip.bounds.width.min(clip.bounds.height) * 0.5;
            clip.radii.top_left = non_negative_finite(clip.radii.top_left).min(maximum);
            clip.radii.top_right = non_negative_finite(clip.radii.top_right).min(maximum);
            clip.radii.bottom_right = non_negative_finite(clip.radii.bottom_right).min(maximum);
            clip.radii.bottom_left = non_negative_finite(clip.radii.bottom_left).min(maximum);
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
    use super::{Border, Clip, Color, CornerRadii, Rect, RoundedRect};

    /// The strip pattern the notification card uses: a child positioned at its parent's content
    /// box, cut by the parent's shape.
    fn strip(parent: RoundedRect, width: f32) -> RoundedRect {
        let content = parent.content_clip();
        RoundedRect::new(
            Rect::new(
                content.bounds.x,
                content.bounds.y,
                width,
                content.bounds.height,
            ),
            CornerRadii::all(0.0),
            Color::srgb8(255, 0, 0),
        )
        .clipped(content)
    }

    #[test]
    fn a_content_clip_keeps_children_inside_the_border() {
        let card = RoundedRect {
            border: Some(Border {
                width: 1.0,
                color: Color::srgb8(0, 0, 0),
            }),
            ..RoundedRect::new(
                Rect::new(10.0, 20.0, 388.0, 150.0),
                CornerRadii::all(16.0),
                Color::TRANSPARENT,
            )
        };

        // The shader draws a border inside the bounds, so a child clipped to the bounds would
        // paint over the outline it is meant to sit within. CSS calls this the padding box.
        let content = card.content_clip();
        assert_eq!(content.bounds, Rect::new(11.0, 21.0, 386.0, 148.0));
        assert_eq!(content.radii, CornerRadii::all(15.0));

        // The strip starts where the outline ends and never reaches the card's own edge.
        let bar = strip(card, 4.0);
        assert_eq!(bar.bounds, Rect::new(11.0, 21.0, 4.0, 148.0));
        assert!(bar.bounds.x > card.bounds.x);
        assert!(bar.bounds.y + bar.bounds.height < card.bounds.y + card.bounds.height);
        assert_eq!(bar.clip, Some(content));
    }

    #[test]
    fn a_borderless_shape_clips_children_to_itself() {
        let plain = RoundedRect::new(
            Rect::new(0.0, 0.0, 100.0, 40.0),
            CornerRadii::all(8.0),
            Color::TRANSPARENT,
        );

        // With no outline to sit inside of, the content box is the shape.
        assert_eq!(plain.content_clip().bounds, plain.bounds);
        assert_eq!(plain.content_clip().radii, plain.radii);
    }

    #[test]
    fn a_border_thicker_than_the_shape_leaves_no_content_at_all() {
        let swallowed = RoundedRect {
            border: Some(Border {
                width: 60.0,
                color: Color::TRANSPARENT,
            }),
            ..RoundedRect::new(
                Rect::new(0.0, 0.0, 20.0, 20.0),
                CornerRadii::all(4.0),
                Color::TRANSPARENT,
            )
        };

        // A negative content box would invert the clip and show the child everywhere except
        // where it belongs, so it collapses to nothing instead.
        let content = swallowed.content_clip();
        assert_eq!(content.bounds.width, 0.0);
        assert_eq!(content.bounds.height, 0.0);
        assert_eq!(content.radii, CornerRadii::all(0.0));
    }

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
    fn a_clip_scales_and_sanitizes_with_the_shape_it_confines() {
        let shape = RoundedRect::new(
            Rect::new(10.0, 20.0, 3.0, 150.0),
            CornerRadii::all(0.0),
            Color::srgb8(255, 0, 0),
        )
        .clipped(Clip {
            bounds: Rect::new(10.0, 20.0, 388.0, 150.0),
            radii: CornerRadii::all(16.0),
        });

        // A clip left in logical units while its shape moved to physical ones would cut the
        // wrong region, so it has to travel with it.
        let scaled = shape.scaled(2.0);
        let clip = scaled.clip.expect("the clip survived scaling");
        assert_eq!(clip.bounds, Rect::new(20.0, 40.0, 776.0, 300.0));
        assert_eq!(clip.radii, CornerRadii::all(32.0));

        // And it is clamped like any other rounded rectangle, so an oversized radius cannot
        // invert the region it is meant to keep.
        let clamped = |radius| {
            RoundedRect::new(
                Rect::new(0.0, 0.0, 10.0, 10.0),
                CornerRadii::all(0.0),
                Color::TRANSPARENT,
            )
            .clipped(Clip {
                bounds: Rect::new(0.0, 0.0, 20.0, 8.0),
                radii: CornerRadii::all(radius),
            })
            .sanitized()
            .clip
            .expect("the clip survived sanitizing")
            .radii
        };
        assert_eq!(clamped(999.0), CornerRadii::all(4.0));
        // A non-finite radius is refused outright, the same as on the shape itself.
        assert_eq!(clamped(f32::INFINITY), CornerRadii::all(0.0));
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
