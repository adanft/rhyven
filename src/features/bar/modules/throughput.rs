//! What the default route is carrying, in both directions.
use super::super::model::{ModuleContent, ModuleId, ModuleReading, ModuleTint};
use crate::platform::network::{Throughput, format_rate};

/// Two arrows side by side, up then down: one mark per direction, in the order the readings that
/// follow are stated. A single two-headed arrow says the same thing in half the width, but it is
/// not the mark the rest of the desktop spells throughput with, and an icon that means the same
/// thing has to look the same everywhere or it stops being recognised.
const GLYPH_THROUGHPUT: &str = "\u{f176}\u{f175}";

/// Network throughput, transmitted then received.
///
/// Both directions in one module rather than two, because they are one fact: a link is either
/// busy or it is not, and splitting them would double a module's width to say the same thing.
/// Transmit comes first, matching how every other tool on the machine states a pair — and each
/// direction wears its own color, which is what tells the two apart without labelling them.
pub(crate) fn network_throughput(throughput: Throughput) -> ModuleContent {
    let mut content = ModuleContent::glyph(
        ModuleId::NetworkThroughput,
        GLYPH_THROUGHPUT,
        ModuleTint::Normal,
    );
    content.readings = vec![
        ModuleReading::new(format_rate(throughput.transmitted), ModuleTint::Danger),
        // Two readings running on, so what separates them is a space — the thing that separates
        // any two words. Written as one rather than measured as a number, because the font
        // already knows how wide its own space is, and the gap the mark keeps from the first
        // reading is a different distance for a different reason.
        ModuleReading::new(
            format!(" {}", format_rate(throughput.received)),
            ModuleTint::Accent,
        ),
    ];
    content
}
