use std::ops::Range;

/// Visible geometry for one constrained, potentially multiline shaped run.
#[derive(Debug, Clone, PartialEq)]
pub struct ConstrainedTextGeometry {
    text_len: usize,
    lines: Vec<TextLineGeometry>,
}

/// One visible horizontal piece of a byte range on one shaped line.
#[derive(Debug, Clone, PartialEq)]
pub struct TextRangeSpan {
    pub x: Range<f32>,
    pub top: f32,
    pub bottom: f32,
    pub baseline: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TextLineGeometry {
    pub top: f32,
    pub bottom: f32,
    pub baseline: f32,
    pub stops: Vec<LineCursorStop>,
    pub segments: Vec<VisibleTextSegment>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LineCursorStop {
    pub byte: usize,
    pub x: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct VisibleTextSegment {
    pub bytes: Range<usize>,
    pub x: Range<f32>,
}

impl ConstrainedTextGeometry {
    pub(crate) fn from_shaped(text_len: usize, lines: Vec<TextLineGeometry>) -> Self {
        Self { text_len, lines }
    }

    /// Resolves only points over visible shaped content. Clipped or ellipsized bytes have no stop.
    pub fn pointer_byte(&self, x: f32, y: f32) -> Option<usize> {
        let line = self
            .lines
            .iter()
            .find(|line| y >= line.top && y < line.bottom)?;
        let left = line
            .segments
            .iter()
            .map(|segment| segment.x.start)
            .min_by(f32::total_cmp)?;
        let right = line
            .segments
            .iter()
            .map(|segment| segment.x.end)
            .max_by(f32::total_cmp)?;
        if x < left || x > right {
            return None;
        }
        line.segments
            .iter()
            .filter(|segment| x >= segment.x.start && x < segment.x.end)
            .min_by(|left, right| {
                (left.x.end - left.x.start).total_cmp(&(right.x.end - right.x.start))
            })
            .and_then(|segment| {
                line.stops
                    .iter()
                    .find(|stop| stop.byte == segment.bytes.start)
                    .map(|stop| stop.byte)
            })
    }

    /// Resolves a point whose Y coordinate is relative to the first rendered baseline.
    pub fn pointer_byte_from_baseline(&self, x: f32, y: f32) -> Option<usize> {
        self.pointer_byte(x, y + self.lines.first()?.baseline)
    }

    pub fn first_baseline(&self) -> Option<f32> {
        self.lines.first().map(|line| line.baseline)
    }

    /// Returns one or more visible pieces per line for a byte range. Invisible bytes contribute
    /// nothing, and adjacent shaped clusters on the same line are merged into one underline span.
    pub fn range_spans(&self, range: Range<usize>) -> Vec<TextRangeSpan> {
        if range.start >= range.end || range.end > self.text_len {
            return Vec::new();
        }
        let mut spans: Vec<TextRangeSpan> = Vec::new();
        for line in &self.lines {
            let mut intervals: Vec<_> = line
                .segments
                .iter()
                .filter(|segment| {
                    segment.bytes.start < range.end && range.start < segment.bytes.end
                })
                .map(|segment| segment.x.clone())
                .collect();
            intervals.sort_by(|left, right| left.start.total_cmp(&right.start));
            for interval in intervals {
                if let Some(previous) = spans.last_mut()
                    && previous.top == line.top
                    && interval.start <= previous.x.end + f32::EPSILON
                {
                    previous.x.end = previous.x.end.max(interval.end);
                } else {
                    spans.push(TextRangeSpan {
                        x: interval,
                        top: line.top,
                        bottom: line.bottom,
                        baseline: line.baseline,
                    });
                }
            }
        }
        spans
    }
}

/// Immutable cursor geometry produced for one shaped text run.
#[derive(Debug, Clone, PartialEq)]
pub struct TextCursorMap {
    revision: u64,
    text_len: usize,
    stops: Vec<CursorStop>,
    word_stops: Vec<usize>,
    selection: Option<Range<usize>>,
    selection_intervals: Vec<Range<f32>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CursorStop {
    pub byte: usize,
    pub strong_x: f32,
    pub visual_left: usize,
    pub visual_right: usize,
}

impl TextCursorMap {
    pub(crate) fn from_shaped(
        revision: u64,
        text_len: usize,
        stops: Vec<CursorStop>,
        word_stops: Vec<usize>,
        selection: Option<Range<usize>>,
        selection_intervals: Vec<Range<f32>>,
    ) -> Self {
        Self {
            revision,
            text_len,
            stops,
            word_stops,
            selection,
            selection_intervals,
        }
    }

    /// Whether this map still describes a string of `len` bytes at `revision`.
    ///
    /// By length rather than by the string itself: what was measured is what the field draws,
    /// and a masked field builds its marks only to draw them.
    pub fn valid_for_len(&self, len: usize, revision: u64) -> bool {
        self.revision == revision && self.text_len == len
    }
    /// How wide the run drew, in the units it was shaped at. The last cursor stop sits after the
    /// final glyph, which is exactly where the next run would have to start.
    pub fn advance(&self) -> f32 {
        self.stops.last().map_or(0.0, |stop| stop.strong_x)
    }

    pub fn caret_x(&self, byte: usize) -> Option<f32> {
        self.stops
            .iter()
            .find(|stop| stop.byte == byte)
            .map(|stop| stop.strong_x)
    }
    pub fn pointer_stop(&self, x: f32) -> Option<usize> {
        self.stops
            .iter()
            .min_by(|left, right| {
                (left.strong_x - x)
                    .abs()
                    .total_cmp(&(right.strong_x - x).abs())
            })
            .map(|stop| stop.byte)
    }
    pub fn visual_move(&self, byte: usize, left: bool) -> Option<usize> {
        self.stops
            .iter()
            .find(|stop| stop.byte == byte)
            .map(|stop| {
                if left {
                    stop.visual_left
                } else {
                    stop.visual_right
                }
            })
    }
    pub fn cluster_before(&self, byte: usize) -> Option<usize> {
        self.stops
            .iter()
            .map(|stop| stop.byte)
            .take_while(|&stop| stop < byte)
            .last()
    }
    pub fn cluster_after(&self, byte: usize) -> Option<usize> {
        self.stops
            .iter()
            .map(|stop| stop.byte)
            .find(|&stop| stop > byte)
    }
    pub fn word_before(&self, byte: usize) -> Option<usize> {
        self.word_stops
            .iter()
            .copied()
            .take_while(|&stop| stop < byte)
            .last()
    }
    pub fn word_after(&self, byte: usize) -> Option<usize> {
        self.word_stops.iter().copied().find(|&stop| stop > byte)
    }
    pub fn word_range_at(&self, byte: usize) -> Option<Range<usize>> {
        let start = self
            .word_stops
            .iter()
            .copied()
            .take_while(|&stop| stop <= byte)
            .last()?;
        let end = self.word_stops.iter().copied().find(|&stop| stop > byte)?;
        (start < end).then_some(start..end)
    }
    pub fn selection_intervals(&self, selection: Range<usize>) -> Option<&[Range<f32>]> {
        (self.selection.as_ref() == Some(&selection)).then_some(&self.selection_intervals)
    }
    pub(crate) fn scaled(mut self, factor: f32) -> Self {
        for stop in &mut self.stops {
            stop.strong_x *= factor;
        }
        for interval in &mut self.selection_intervals {
            interval.start *= factor;
            interval.end *= factor;
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry() -> ConstrainedTextGeometry {
        ConstrainedTextGeometry::from_shaped(
            "one two three".len(),
            vec![
                TextLineGeometry {
                    top: 0.0,
                    bottom: 10.0,
                    baseline: 8.0,
                    stops: vec![
                        LineCursorStop { byte: 0, x: 0.0 },
                        LineCursorStop { byte: 4, x: 40.0 },
                        LineCursorStop { byte: 7, x: 70.0 },
                    ],
                    segments: vec![
                        VisibleTextSegment {
                            bytes: 0..4,
                            x: 0.0..40.0,
                        },
                        VisibleTextSegment {
                            bytes: 4..7,
                            x: 40.0..70.0,
                        },
                    ],
                },
                TextLineGeometry {
                    top: 10.0,
                    bottom: 20.0,
                    baseline: 18.0,
                    stops: vec![
                        LineCursorStop { byte: 8, x: 0.0 },
                        LineCursorStop { byte: 13, x: 50.0 },
                    ],
                    segments: vec![VisibleTextSegment {
                        bytes: 8..13,
                        x: 0.0..50.0,
                    }],
                },
            ],
        )
    }

    #[test]
    fn the_same_x_resolves_against_the_line_at_y() {
        let geometry = geometry();
        assert_eq!(geometry.pointer_byte(35.0, 5.0), Some(0));
        assert_eq!(geometry.pointer_byte(35.0, 15.0), Some(8));
    }

    #[test]
    fn a_wrapped_range_produces_one_span_per_visible_line() {
        let spans = geometry().range_spans(4..13);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].x, 40.0..70.0);
        assert_eq!(spans[1].x, 0.0..50.0);
        assert_eq!(spans[1].baseline, 18.0);
    }

    #[test]
    fn invisible_and_invalid_ranges_have_no_geometry() {
        let geometry = geometry();
        assert!(geometry.range_spans(7..8).is_empty());
        assert!(geometry.range_spans(13..14).is_empty());
        assert!(geometry.range_spans(8..8).is_empty());
        assert_eq!(geometry.pointer_byte(80.0, 5.0), None);
        assert_eq!(geometry.pointer_byte(10.0, 25.0), None);
    }

    #[test]
    fn byte_ranges_remain_utf8_indexed() {
        let text = "aéz";
        let geometry = ConstrainedTextGeometry::from_shaped(
            text.len(),
            vec![TextLineGeometry {
                top: 0.0,
                bottom: 12.0,
                baseline: 9.0,
                stops: vec![
                    LineCursorStop { byte: 0, x: 0.0 },
                    LineCursorStop { byte: 1, x: 10.0 },
                    LineCursorStop { byte: 3, x: 20.0 },
                    LineCursorStop { byte: 4, x: 30.0 },
                ],
                segments: vec![
                    VisibleTextSegment {
                        bytes: 0..1,
                        x: 0.0..10.0,
                    },
                    VisibleTextSegment {
                        bytes: 1..3,
                        x: 10.0..20.0,
                    },
                    VisibleTextSegment {
                        bytes: 3..4,
                        x: 20.0..30.0,
                    },
                ],
            }],
        );
        assert_eq!(geometry.pointer_byte(15.0, 6.0), Some(1));
        assert_eq!(geometry.range_spans(1..3)[0].x, 10.0..20.0);
    }
}
