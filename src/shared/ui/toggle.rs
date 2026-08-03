use super::{Color, CornerRadii, Rect, RoundedRect};

/// Pure visual geometry for a two-state switch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToggleSwitch {
    pub track: RoundedRect,
    pub thumb: RoundedRect,
}

impl ToggleSwitch {
    pub fn new(
        bounds: Rect,
        on: bool,
        on_track: Color,
        off_track: Color,
        on_thumb: Color,
        off_thumb: Color,
    ) -> Self {
        let width = finite_non_negative(bounds.width);
        let height = finite_non_negative(bounds.height);
        let x = finite_or_zero(bounds.x);
        let y = finite_or_zero(bounds.y);
        let thumb_diameter = width.min(height);
        let thumb_x = if on { x + width - thumb_diameter } else { x };
        let thumb_y = y + (height - thumb_diameter) * 0.5;

        Self {
            track: RoundedRect::new(
                Rect::new(x, y, width, height),
                CornerRadii::all(height * 0.5),
                if on { on_track } else { off_track },
            ),
            thumb: RoundedRect::new(
                Rect::new(thumb_x, thumb_y, thumb_diameter, thumb_diameter),
                CornerRadii::all(thumb_diameter * 0.5),
                if on { on_thumb } else { off_thumb },
            ),
        }
    }
}

fn finite_or_zero(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

fn finite_non_negative(value: f32) -> f32 {
    finite_or_zero(value).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON_TRACK: Color = Color::srgb8(0x89, 0xb4, 0xfa);
    const OFF_TRACK: Color = Color::srgb8(0x31, 0x32, 0x44);
    const ON_THUMB: Color = Color::srgb8(0x18, 0x18, 0x25);
    const OFF_THUMB: Color = Color::srgb8(0xba, 0xc2, 0xde);

    #[test]
    fn switch_moves_the_thumb_and_changes_the_track_for_each_state() {
        let bounds = Rect::new(10.0, 20.0, 42.0, 24.0);
        let off = ToggleSwitch::new(bounds, false, ON_TRACK, OFF_TRACK, ON_THUMB, OFF_THUMB);
        let on = ToggleSwitch::new(bounds, true, ON_TRACK, OFF_TRACK, ON_THUMB, OFF_THUMB);

        assert_eq!(off.track.fill, OFF_TRACK);
        assert_eq!(on.track.fill, ON_TRACK);
        assert_eq!(off.thumb.fill, OFF_THUMB);
        assert_eq!(on.thumb.fill, ON_THUMB);
        assert_eq!(off.thumb.bounds, Rect::new(10.0, 20.0, 24.0, 24.0));
        assert_eq!(on.thumb.bounds, Rect::new(28.0, 20.0, 24.0, 24.0));
        assert_eq!(on.track.radii, CornerRadii::all(12.0));
        assert_eq!(on.thumb.radii, CornerRadii::all(12.0));
    }

    #[test]
    fn constrained_bounds_keep_the_thumb_inside_the_track() {
        let switch = ToggleSwitch::new(
            Rect::new(10.0, 20.0, 12.0, 24.0),
            true,
            ON_TRACK,
            OFF_TRACK,
            ON_THUMB,
            OFF_THUMB,
        );

        assert_eq!(switch.thumb.bounds, Rect::new(10.0, 26.0, 12.0, 12.0));
        assert!(switch.thumb.bounds.x >= switch.track.bounds.x);
        assert!(
            switch.thumb.bounds.x + switch.thumb.bounds.width
                <= switch.track.bounds.x + switch.track.bounds.width
        );
        assert!(switch.thumb.bounds.y >= switch.track.bounds.y);
        assert!(
            switch.thumb.bounds.y + switch.thumb.bounds.height
                <= switch.track.bounds.y + switch.track.bounds.height
        );
    }
}
