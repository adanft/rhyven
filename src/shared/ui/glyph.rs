//! What this shell draws for a piece of system state, decided once for every surface that draws it.
//!
//! The bar and the control centre report the same radios, the same power profile and the same
//! microphone, and each had picked its own codepoint for each of them — eleven of them, three under
//! different names for the same glyph. `GLYPH_WIFI_ENABLED` and `GLYPH_WIFI_IDLE` were one
//! codepoint; so were `GLYPH_MICROPHONE` and `GLYPH_INPUT`, and their muted pair.
//!
//! Nothing was wrong: they all happened to agree. What they could not do is stay agreed, and
//! [`super::stance`] already carries the note about how that goes. A user who opens the panel from
//! the bar sees both at once, so a disagreement between them is not a subtle one.
//!
//! Only the states both surfaces mean identically live here. A ladder — the wireless signal bars,
//! the battery and backlight steps — belongs to whichever surface draws it, because a ladder is a
//! scale one surface chose and not a state the other also has a word for.

/// Wireless: associated to a network.
pub(crate) const WIFI_CONNECTED: &str = "\u{f0928}";
/// Wireless: the radio is on but not associated to anything.
pub(crate) const WIFI_IDLE: &str = "\u{f092f}";
/// Wireless: the radio is off.
pub(crate) const WIFI_OFF: &str = "\u{f092d}";

/// Bluetooth: powered, nothing connected.
pub(crate) const BLUETOOTH: &str = "\u{f00af}";
/// Bluetooth: powered with a device connected.
pub(crate) const BLUETOOTH_CONNECTED: &str = "\u{f00b1}";
/// Bluetooth: the adapter is off.
pub(crate) const BLUETOOTH_OFF: &str = "\u{f00b2}";

/// The three power profiles, which are the only three the daemon offers.
pub(crate) const POWER_SAVER: &str = "\u{f1906}";
pub(crate) const BALANCED: &str = "\u{f0680}";
pub(crate) const PERFORMANCE: &str = "\u{f1807}";

/// The capture device. Named for what it is rather than for its role, because the control centre
/// has an output device beside it and "input" alone does not say which of the two.
pub(crate) const MICROPHONE: &str = "\u{ed03}";
/// The capture device, muted.
pub(crate) const MICROPHONE_MUTED: &str = "\u{f131}";

#[cfg(test)]
mod tests {
    use super::*;

    const EVERY: [(&str, &str); 11] = [
        ("WIFI_CONNECTED", WIFI_CONNECTED),
        ("WIFI_IDLE", WIFI_IDLE),
        ("WIFI_OFF", WIFI_OFF),
        ("BLUETOOTH", BLUETOOTH),
        ("BLUETOOTH_CONNECTED", BLUETOOTH_CONNECTED),
        ("BLUETOOTH_OFF", BLUETOOTH_OFF),
        ("POWER_SAVER", POWER_SAVER),
        ("BALANCED", BALANCED),
        ("PERFORMANCE", PERFORMANCE),
        ("MICROPHONE", MICROPHONE),
        ("MICROPHONE_MUTED", MICROPHONE_MUTED),
    ];

    /// No two states share a glyph.
    ///
    /// This is the failure that does not look like one. A radio that is off drawn with the glyph
    /// for a radio that is connected reads as a working connection, and nothing anywhere reports a
    /// fault — the surface is doing exactly what it was told.
    #[test]
    fn every_state_has_its_own_mark() {
        for (index, (name, glyph)) in EVERY.iter().enumerate() {
            for (earlier, seen) in &EVERY[..index] {
                assert_ne!(glyph, seen, "{name} draws the same mark as {earlier}");
            }
        }
    }

    /// Each is exactly one character.
    ///
    /// Every surface here lays a glyph out in a slot sized for one. Two characters overflow it and
    /// an empty string collapses it, and neither is something a layout test would catch — the text
    /// is measured, so the row simply comes out the wrong width.
    #[test]
    fn each_mark_is_a_single_character() {
        for (name, glyph) in EVERY {
            assert_eq!(
                glyph.chars().count(),
                1,
                "{name} is not one character: {glyph:?}"
            );
        }
    }
}
