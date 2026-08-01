//! Pure text contracts shared by UI layout, editing, and renderer adapters.

mod edit;
mod model;
mod shaped;

pub use edit::{EditAction, TextInput};
pub use model::{
    FontStack, IconGlyph, LineMetrics, Text, TextAlignment, TextConstraint, TextMetrics,
    TextOverflow, TextStyle, stable_baseline_in_box,
};
pub(crate) use shaped::CursorStop;
pub use shaped::TextCursorMap;
