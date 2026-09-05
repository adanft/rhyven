//! How far under the bar the surfaces it opens hang.
//!
//! One number, because two panels opened from the same bar sitting at two heights is something a
//! person sees immediately and cannot name. They were twenty-one pixels apart: the control center
//! hung three below the bar's own end, and the notification center kept a margin of twenty-four
//! on top of the strip the compositor had already moved it past.
//!
//! Here rather than with either of them. The control center is a feature in its own process and
//! the center belongs to the resident service; neither owns a measurement the other has to match,
//! and a copy in each is exactly the arrangement that drifted.
//!
//! It is measured from the bar's own end, whatever a file makes that. What differs between the two
//! is only where that end already is: an overlay covers the whole output and adds this to the end
//! the bar told it, and a layer surface that respects the bar's reserved strip has been moved to
//! that end already and adds this to nothing.

/// The seam between the bar and anything it opens.
///
/// A hairline rather than a gap, the same one an island keeps from the bar's own far side: what is
/// below the bar reads as hanging from it, and a gap wide enough to notice reads as two unrelated
/// surfaces that happen to be near each other.
///
/// Untested here, and deliberately: an assertion about a constant in the file that declares it is
/// a thing the compiler already knows. What is worth holding is that two panels opened from one
/// bar land at the same height, and that is held where both of them can be reached at once.
pub(crate) const UNDER_THE_BAR: f32 = 3.0;
