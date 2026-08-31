//! Pure text contracts shared by UI layout, editing, and renderer adapters.

mod edit;
mod model;
mod shaped;

pub use edit::{EditAction, TextInput};
pub use model::{
    FontStack, FontWeight, IconGlyph, LineMetrics, Text, TextAlignment, TextConstraint,
    TextOverflow, TextStyle, Tint, stable_baseline_in_box,
};
pub use shaped::{ConstrainedTextGeometry, TextCursorMap, TextRangeSpan};
pub(crate) use shaped::{CursorStop, LineCursorStop, TextLineGeometry, VisibleTextSegment};
