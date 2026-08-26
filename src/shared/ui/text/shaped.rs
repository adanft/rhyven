use std::ops::Range;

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
