//! Pure text contracts shared by UI layout, editing, and renderer adapters.

mod edit;
mod model;

pub use edit::{EditAction, TextInput};
pub use model::{
    FontStack, IconGlyph, LineMetrics, Text, TextAlignment, TextConstraint, TextOverflow,
    TextStyle, stable_baseline_in_box,
};
