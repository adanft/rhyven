//! Pure visual and hit-testing geometry for a horizontal slider.
//!
//! Shared across surfaces that adjust bounded continuous or stepped values (volume, brightness,
//! bar geometry, idle lock timeout). Keeps track height, handle diameter, and pointer grab band
//! consistent everywhere in the shell.

use super::{Color, CornerRadii, Rect, RoundedRect};

/// Track rail height in logical pixels, matching the control center's quick sliders.
pub(crate) const TRACK_HEIGHT: f32 = 8.0;
/// Circular handle diameter in logical pixels.
pub(crate) const HANDLE_SIZE: f32 = 14.0;
/// Vertical hit target height around the rail so thin tracks remain effortless to grab.
pub(crate) const GRAB_HEIGHT: f32 = 24.0;

/// Pure horizontal slider layout for one track rectangle and normalized ratio (`0.0..=1.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Slider {
    pub track: RoundedRect,
    pub fill: RoundedRect,
    pub handle: RoundedRect,
    pub grab: Rect,
}

impl Slider {
    /// Builds a slider along `track_bounds` (already centered vertically at [`TRACK_HEIGHT`]).
    pub(crate) fn new(
        track_bounds: Rect,
        ratio: f32,
        track_color: Color,
        fill_color: Color,
        handle_color: Color,
    ) -> Self {
        let width = finite_non_negative(track_bounds.width);
        let height = finite_non_negative(track_bounds.height);
        let x = finite_or_zero(track_bounds.x);
        let y = finite_or_zero(track_bounds.y);
        let clamped = if ratio.is_finite() {
            ratio.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let radius = height * 0.5;
        let travel = (width - HANDLE_SIZE).max(0.0);
        let handle_x = x + travel * clamped;
        let handle_y = y + (height - HANDLE_SIZE) * 0.5;
        let fill_width = if clamped <= 0.0 {
            0.0
        } else {
            (handle_x + HANDLE_SIZE * 0.5 - x).clamp(0.0, width)
        };
        let grab_height = GRAB_HEIGHT.max(height);
        let grab_y = y + (height - grab_height) * 0.5;

        Self {
            track: RoundedRect::new(
                Rect::new(x, y, width, height),
                CornerRadii::all(radius),
                track_color,
            ),
            fill: RoundedRect::new(
                Rect::new(x, y, fill_width, height),
                CornerRadii::all(radius),
                fill_color,
            ),
            handle: RoundedRect::new(
                Rect::new(handle_x, handle_y, HANDLE_SIZE, HANDLE_SIZE),
                CornerRadii::all(HANDLE_SIZE * 0.5),
                handle_color,
            ),
            grab: Rect::new(x, grab_y, width, grab_height),
        }
    }

    /// Maps a horizontal pointer coordinate onto `0.0..=1.0` along `track_bounds`.
    pub(crate) fn ratio_at(track_bounds: Rect, x: f32) -> f32 {
        let width = finite_non_negative(track_bounds.width);
        if width <= 0.0 || !x.is_finite() {
            return 0.0;
        }
        let travel = (width - HANDLE_SIZE).max(1.0);
        let origin = finite_or_zero(track_bounds.x) + HANDLE_SIZE * 0.5;
        ((x - origin) / travel).clamp(0.0, 1.0)
    }

    /// Maps a horizontal pointer coordinate onto an integer in `min..=max`.
    pub(crate) fn value_at(track_bounds: Rect, x: f32, min: u32, max: u32) -> u32 {
        if max <= min {
            return min;
        }
        let span = (max - min) as f32;
        min + (Self::ratio_at(track_bounds, x) * span).round() as u32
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

    const PALETTE: crate::theme::Palette = Theme::DEFAULT.palette;

    #[test]
    fn handle_stays_inside_track_at_both_ends_and_ratio_round_trips() {
        let track = Rect::new(20.0, 50.0, 200.0, TRACK_HEIGHT);
        let start = Slider::new(track, 0.0, PALETTE.border, PALETTE.primary, PALETTE.text);
        let end = Slider::new(track, 1.0, PALETTE.border, PALETTE.primary, PALETTE.text);

        assert_eq!(start.handle.bounds.x, track.x);
        assert_eq!(
            end.handle.bounds.x + end.handle.bounds.width,
            track.x + track.width
        );
        assert_eq!(start.fill.bounds.width, 0.0);
        assert!(end.fill.bounds.width > 0.0 && end.fill.bounds.width <= track.width);
        assert!(start.grab.height >= GRAB_HEIGHT);

        assert_eq!(Slider::value_at(track, track.x, 0, 64), 0);
        assert_eq!(Slider::value_at(track, track.x + track.width, 0, 64), 64);
        assert_eq!(
            Slider::value_at(track, track.x + track.width * 0.5, 0, 64),
            32
        );
    }

    #[test]
    fn non_finite_inputs_sanitize_without_nan() {
        let track = Rect::new(f32::NAN, 10.0, 100.0, TRACK_HEIGHT);
        let slider = Slider::new(
            track,
            f32::INFINITY,
            PALETTE.border,
            PALETTE.primary,
            PALETTE.text,
        );
        assert!(slider.handle.bounds.x.is_finite());
        assert_eq!(Slider::ratio_at(track, f32::NAN), 0.0);
    }
}
