//! The hue a machine's stance wears, decided once for every surface that draws one.
//!
//! Two surfaces show the power profile: the bar tints its glyph, and the control centre fills a
//! button behind one. They speak different vocabularies — the bar picks a named tint and resolves
//! it while laying out, the panel asks the palette for a colour and paints a plate — so what they
//! can share is not the drawing but the one decision underneath both: which role of the palette
//! each stance is.
//!
//! Here, so that a retune moves both together. Each surface picking its own roles is how the
//! speaker mark drifted, and a stance that read as calm on the bar and as a warning on the panel
//! would be worse than the speaker was: those two disagreed about a level, these would disagree
//! about what the machine is doing.

use crate::platform::system_services::PowerProfile;
use crate::shared::ui::Color;
use crate::theme::Palette;

/// The palette role a stance is drawn in.
///
/// Gentlest to hardest: the secondary hue for a machine deliberately slowed, the informational one
/// for its ordinary stance, and the danger hue for a machine let off its leash. The last is not a
/// fault — it is the strongest thing this palette says, which is what a stance running hot on
/// purpose is worth.
pub(crate) const fn power_profile_tone(profile: PowerProfile, palette: &Palette) -> Color {
    match profile {
        PowerProfile::PowerSaver => palette.secondary,
        PowerProfile::Balanced => palette.info,
        PowerProfile::Performance => palette.danger,
    }
}
