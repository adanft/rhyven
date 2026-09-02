//! Where everything on the lock screen sits, for one output's size.
//!
//! Four corners and a centre. The keyboard layout's name is top-left and the clock top-right
//! with the date under it, so the readings stay out of the middle; the portrait, the field and
//! the line under it stack in the centre as one block, centred on the output. Every output gets
//! this same arrangement at its own size — the block is the same shape on each, and a reading in
//! a corner is a reading in that output's corner.
//!
//! Text here is anchored, not measured: no shaper runs in a pure layout. Each anchor carries the
//! box the run is constrained to and the baseline it sits on; a right-aligned run is given a box
//! ending at the margin and told to align to its end, so it hugs the margin whatever its
//! letters measure. The box's width is a generous estimate from the run's length, and only the
//! overlap rules below depend on it.

use crate::shared::ui::{Rect, TextAlignment};
use crate::theme::{Metrics, Theme};

const METRICS: Metrics = Theme::DEFAULT.metrics;

/// The air between the screen's edge and anything in a corner.
const MARGIN: f32 = 40.0;
/// The portrait's diameter when the output has room for it.
const AVATAR_DIAMETER: f32 = 180.0;
/// The portrait is never smaller than this: below it a picture reads as a dot.
const AVATAR_MINIMUM: f32 = 48.0;
/// Between the portrait and the field.
const AVATAR_GAP: f32 = 28.0;
/// The field is wider than the shell's other fields, which sit in panels: alone on a screen it
/// is the one place the eye has to find, and a narrow one is easy to miss.
const FIELD_WIDTH: f32 = 300.0;
/// One step taller than the shell's field, for the same reason. The field is still a capsule.
const FIELD_HEIGHT: f32 = crate::shared::ui::field::HEIGHT + 10.0;
/// Between the field and the line under it.
const MESSAGE_GAP: f32 = 16.0;
/// The clock at its largest, on an output with room for it. The theme's largest step is a panel
/// heading; a clock alone on a screen is a different kind of thing and takes a size of its own.
const CLOCK_SIZE: f32 = 96.0;
/// The clock shrinks with the output so it never crowds the portrait on a short one: this many
/// clock heights fit in the output's height.
const CLOCK_HEIGHTS_PER_SCREEN: f32 = 8.0;
/// Between the clock's descenders and the date's top.
const DATE_GAP: f32 = 12.0;
/// How far below its baseline a run's ink reaches, in ems — the descender of the faces this
/// shell draws with, with a little to spare.
const DESCENDER_EM: f32 = 0.25;
/// How wide one character is taken to be, in ems, for an anchor's box. Wide for the digits and
/// letters this shell's faces draw, so a box is never narrower than its run.
const EM_PER_CHARACTER: f32 = 0.65;
/// The longest a clock reading gets: five characters, `HH:MM`.
const CLOCK_CHARACTERS: f32 = 5.0;
/// The longest a date or layout name is given room for before it is cut with an ellipsis.
const READING_CHARACTERS: f32 = 30.0;

/// One line of text: the box it is constrained to, the baseline it sits on, and its size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TextAnchor {
    pub bounds: Rect,
    pub baseline: f32,
    pub size: f32,
    pub alignment: TextAlignment,
}

impl TextAnchor {
    /// The run's right edge, where it ends when aligned to the end of its box.
    #[cfg(test)]
    fn right(self) -> f32 {
        self.bounds.x + self.bounds.width
    }

    /// The box the run's ink can reach: from the baseline up by the size, and down by the
    /// descender.
    #[cfg(test)]
    fn ink(self) -> Rect {
        Rect::new(
            self.bounds.x,
            self.baseline - self.size,
            self.bounds.width,
            self.size * (1.0 + DESCENDER_EM),
        )
    }

    /// Where the ink ends, below the baseline.
    fn ink_bottom(self) -> f32 {
        self.baseline + self.size * DESCENDER_EM
    }
}

/// Everything on the lock screen, placed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Layout {
    /// The whole output, which the wallpaper and its veil cover.
    pub surface: Rect,
    pub layout_label: TextAnchor,
    pub clock: TextAnchor,
    pub date: TextAnchor,
    /// The square the portrait's circle is inscribed in.
    pub avatar: Rect,
    pub field: Rect,
    pub message: TextAnchor,
}

impl Layout {
    /// Places everything for an output `width` by `height` logical pixels.
    #[allow(dead_code, reason = "consumed by the lock session, the next work unit")]
    pub(crate) fn for_surface(width: i32, height: i32) -> Self {
        let width = width.max(0) as f32;
        let height = height.max(0) as f32;
        let surface = Rect::new(0.0, 0.0, width, height);
        let reading_size = METRICS.typography.header;

        let clock_size = CLOCK_SIZE.min(height / CLOCK_HEIGHTS_PER_SCREEN).max(0.0);
        let clock_width = box_width(CLOCK_CHARACTERS, clock_size);
        let clock = TextAnchor {
            bounds: Rect::new(
                width - MARGIN - clock_width,
                MARGIN,
                clock_width,
                clock_size,
            ),
            baseline: MARGIN + clock_size,
            size: clock_size,
            alignment: TextAlignment::End,
        };
        let date_width = box_width(READING_CHARACTERS, reading_size);
        let date_top = clock.ink_bottom() + DATE_GAP;
        let date = TextAnchor {
            bounds: Rect::new(
                width - MARGIN - date_width,
                date_top,
                date_width,
                reading_size,
            ),
            baseline: date_top + reading_size,
            size: reading_size,
            alignment: TextAlignment::End,
        };
        let label_width = box_width(READING_CHARACTERS, reading_size);
        let layout_label = TextAnchor {
            bounds: Rect::new(MARGIN, MARGIN, label_width, reading_size),
            baseline: MARGIN + reading_size,
            size: reading_size,
            alignment: TextAlignment::Start,
        };

        // The centre block: portrait, gap, field, gap, message line. It is centred on the
        // output but never rises into the band the corner readings occupy — on a short, narrow
        // output the date's box reaches the middle, and a portrait under it would sit on the
        // words. What the output can spare below that band is the block's room, and the portrait
        // is the part that gives.
        let message_size = METRICS.typography.title;
        let band = date.ink_bottom().max(layout_label.ink_bottom()) + AVATAR_GAP;
        let fixed = AVATAR_GAP + FIELD_HEIGHT + MESSAGE_GAP + message_size;
        let room = (height - band - MARGIN - fixed).max(0.0);
        let avatar_diameter = AVATAR_DIAMETER.min(room).max(AVATAR_MINIMUM);
        let block_height = avatar_diameter + fixed;
        // Where the portrait's floor and the band cannot both be honoured, the band's air gives
        // first, then the bottom margin: the readings' ink is still clear of the portrait, and a
        // portrait that reads as a person beats one that keeps its distance.
        let block_top = ((height - block_height) * 0.5)
            .max(band)
            .min((height - MARGIN - block_height).max(0.0));
        let avatar = Rect::new(
            (width - avatar_diameter) * 0.5,
            block_top,
            avatar_diameter,
            avatar_diameter,
        );
        let field_width = FIELD_WIDTH.min((width - MARGIN * 2.0).max(0.0));
        let field = Rect::new(
            (width - field_width) * 0.5,
            avatar.y + avatar.height + AVATAR_GAP,
            field_width,
            FIELD_HEIGHT,
        );
        let message = TextAnchor {
            bounds: Rect::new(
                MARGIN,
                field.y + field.height + MESSAGE_GAP,
                (width - MARGIN * 2.0).max(0.0),
                message_size,
            ),
            baseline: field.y + field.height + MESSAGE_GAP + message_size,
            size: message_size,
            alignment: TextAlignment::Center,
        };

        Self {
            surface,
            layout_label,
            clock,
            date,
            avatar,
            field,
            message,
        }
    }
}

/// The box a run of `characters` at `size` is given.
fn box_width(characters: f32, size: f32) -> f32 {
    characters * size * EM_PER_CHARACTER
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZES: [(i32, i32); 3] = [(1920, 1080), (1280, 720), (640, 360)];

    fn overlaps(a: Rect, b: Rect) -> bool {
        a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
    }

    fn within(inner: Rect, outer: Rect) -> bool {
        inner.x >= outer.x
            && inner.y >= outer.y
            && inner.x + inner.width <= outer.x + outer.width
            && inner.y + inner.height <= outer.y + outer.height
    }

    #[test]
    fn the_centre_block_is_centred_on_the_output() {
        for (width, height) in SIZES {
            let layout = Layout::for_surface(width, height);
            let centre = width as f32 * 0.5;
            let mid = |rect: Rect| rect.x + rect.width * 0.5;

            assert!(
                (mid(layout.avatar) - centre).abs() < 0.01,
                "{width}x{height}"
            );
            assert!(
                (mid(layout.field) - centre).abs() < 0.01,
                "{width}x{height}"
            );
            assert!(
                (mid(layout.message.bounds) - centre).abs() < 0.01,
                "{width}x{height}"
            );
            assert_eq!(layout.message.alignment, TextAlignment::Center);
            // A circle, not an oval.
            assert_eq!(layout.avatar.width, layout.avatar.height);
        }
        // And on an output with room, the block sits mid-screen: as much air above the portrait
        // as below the message line.
        for (width, height) in [(1920, 1080), (1280, 720)] {
            let layout = Layout::for_surface(width, height);
            let above = layout.avatar.y;
            let below = height as f32 - layout.message.baseline;
            assert!(
                (above - below).abs() < layout.message.size,
                "{width}x{height}: {above} above, {below} below"
            );
        }
        // A short, narrow output has no such room: the block is pushed under the readings
        // rather than drawn through them.
        let short = Layout::for_surface(640, 360);
        assert!(short.avatar.y > short.date.baseline);
    }

    #[test]
    fn the_readings_hug_their_corners() {
        for (width, height) in SIZES {
            let layout = Layout::for_surface(width, height);
            let right = width as f32 - MARGIN;

            assert_eq!(layout.clock.right(), right, "{width}x{height}");
            assert_eq!(layout.date.right(), right, "{width}x{height}");
            assert_eq!(layout.clock.alignment, TextAlignment::End);
            assert_eq!(layout.date.alignment, TextAlignment::End);
            assert!(layout.date.baseline > layout.clock.baseline);
            assert_eq!(layout.layout_label.bounds.x, MARGIN);
            assert_eq!(layout.layout_label.alignment, TextAlignment::Start);
            assert_eq!(layout.layout_label.bounds.y, MARGIN);
            assert_eq!(layout.clock.bounds.y, MARGIN);
        }
    }

    #[test]
    fn nothing_overlaps_and_everything_is_on_the_screen() {
        for (width, height) in SIZES {
            let layout = Layout::for_surface(width, height);
            let boxes = [
                ("layout label", layout.layout_label.ink()),
                ("clock", layout.clock.ink()),
                ("date", layout.date.ink()),
                ("avatar", layout.avatar),
                ("field", layout.field),
                ("message", layout.message.ink()),
            ];

            for (index, (name, rect)) in boxes.iter().enumerate() {
                assert!(within(*rect, layout.surface), "{width}x{height}: {name}");
                for (other, other_rect) in &boxes[..index] {
                    assert!(
                        !overlaps(*rect, *other_rect),
                        "{width}x{height}: {name} overlaps {other}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_portrait_gives_way_on_a_short_output_and_the_clock_with_it() {
        let tall = Layout::for_surface(1920, 1080);
        let short = Layout::for_surface(640, 360);

        assert_eq!(tall.avatar.width, AVATAR_DIAMETER);
        assert_eq!(tall.clock.size, CLOCK_SIZE);
        assert!(short.avatar.width < AVATAR_DIAMETER);
        assert!(short.avatar.width >= AVATAR_MINIMUM);
        assert!(short.clock.size < CLOCK_SIZE);
        // The field does not give: it is the one thing the screen exists for.
        assert_eq!(short.field.width, FIELD_WIDTH);
        assert_eq!(short.field.height, tall.field.height);
    }

    #[test]
    fn a_degenerate_output_places_nothing_above_the_top() {
        // Nothing here has to look right; it has to stay finite, non-negative in size, and start
        // on the screen. The portrait keeps its floor even on an output narrower than it, which
        // is the one thing allowed to hang past an edge.
        for (width, height) in [(0, 0), (-5, 10), (200, 100)] {
            let layout = Layout::for_surface(width, height);
            for rect in [layout.avatar, layout.field, layout.message.bounds] {
                assert!(rect.y >= 0.0, "{width}x{height}: {rect:?}");
                assert!(rect.width >= 0.0 && rect.height >= 0.0);
                assert!(rect.x.is_finite() && rect.y.is_finite());
            }
            assert!(layout.field.x >= 0.0);
            assert!(layout.clock.size >= 0.0);
            assert_eq!(layout.avatar.width, AVATAR_MINIMUM);
        }
    }
}
