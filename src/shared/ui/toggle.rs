use super::{Color, ControlColors, CornerRadii, Rect, RoundedRect};

/// Pure visual geometry for a two-state switch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToggleSwitch {
    pub track: RoundedRect,
    pub thumb: RoundedRect,
}

impl ToggleSwitch {
    /// The thumb position continues to show the value. A focus ring, if
    /// present, belongs to the keyboard and is independent of pointer paint.
    pub(crate) fn hovered(mut self, hovered: bool, colors: ControlColors) -> Self {
        if hovered {
            self.track.fill = colors.hover;
            self.thumb.fill = colors.hover_ink;
        }
        self
    }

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
        let thumb_clearance = 1.0;
        let thumb_diameter = (width.min(height) - thumb_clearance * 2.0).max(0.0);
        let thumb_x = if on {
            x + width - thumb_clearance - thumb_diameter
        } else {
            x + thumb_clearance
        };
        let thumb_y = y + thumb_clearance + (height - thumb_diameter - thumb_clearance * 2.0) * 0.5;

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
    use crate::theme::Theme;

    // Fixtures drawn from the real theme, so a test never asserts against a shade the shell
    // stopped using.
    const PALETTE: crate::theme::Palette = Theme::DEFAULT.palette;
    const ON_TRACK: Color = PALETTE.info;
    const OFF_TRACK: Color = PALETTE.surface;
    const ON_THUMB: Color = PALETTE.background;
    const OFF_THUMB: Color = PALETTE.text_muted;

    #[test]
    fn switch_moves_the_thumb_and_changes_the_track_for_each_state() {
        let bounds = Rect::new(10.0, 20.0, 42.0, 24.0);
        let off = ToggleSwitch::new(bounds, false, ON_TRACK, OFF_TRACK, ON_THUMB, OFF_THUMB);
        let on = ToggleSwitch::new(bounds, true, ON_TRACK, OFF_TRACK, ON_THUMB, OFF_THUMB);

        assert_eq!(off.track.fill, OFF_TRACK);
        assert_eq!(on.track.fill, ON_TRACK);
        assert_eq!(off.thumb.fill, OFF_THUMB);
        assert_eq!(on.thumb.fill, ON_THUMB);
        assert_eq!(off.thumb.bounds, Rect::new(11.0, 21.0, 22.0, 22.0));
        assert_eq!(on.thumb.bounds, Rect::new(29.0, 21.0, 22.0, 22.0));
        assert_eq!(on.track.radii, CornerRadii::all(12.0));
        assert_eq!(on.thumb.radii, CornerRadii::all(11.0));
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

        assert_eq!(switch.thumb.bounds, Rect::new(11.0, 27.0, 10.0, 10.0));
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

    #[test]
    fn twenty_pixel_track_insets_the_eighteen_pixel_thumb_symmetrically() {
        let bounds = Rect::new(100.0, 200.0, 36.0, 20.0);
        let off = ToggleSwitch::new(bounds, false, ON_TRACK, OFF_TRACK, ON_THUMB, OFF_THUMB);
        let on = ToggleSwitch::new(bounds, true, ON_TRACK, OFF_TRACK, ON_THUMB, OFF_THUMB);

        assert_eq!(off.thumb.bounds, Rect::new(101.0, 201.0, 18.0, 18.0));
        assert_eq!(on.thumb.bounds, Rect::new(117.0, 201.0, 18.0, 18.0));
        for thumb in [off.thumb.bounds, on.thumb.bounds] {
            assert_eq!(thumb.y - bounds.y, 1.0);
            assert_eq!(bounds.y + bounds.height - (thumb.y + thumb.height), 1.0);
        }
        assert_eq!(off.thumb.bounds.x - bounds.x, 1.0);
        assert_eq!(
            bounds.x + bounds.width - (on.thumb.bounds.x + on.thumb.bounds.width),
            1.0
        );
    }
}
