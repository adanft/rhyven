//! The shell's one speaker mark: which of three glyphs a level that is coming out wears.
//!
//! Two surfaces answered this separately and had drifted. The bar stepped through three speakers
//! in thirds; the control center used two of the same three, at forty. So between thirty-four and
//! sixty-six one level wore one wave on the bar and either none or two on the panel — the same
//! machine, the same moment, two answers a hand's width apart on one screen.
//!
//! What is shared is the ramp and nothing else. Each surface still decides for itself what a
//! silenced endpoint looks like, because they decided differently on purpose: the panel collapses
//! a level nothing comes out at into the crossed-out speaker, and the bar keeps the ramp there
//! because it writes the number beside it.

/// Where the speaker gains another wave. Thirds, so each of the three covers an equal share of the
/// range and none of them is the one you almost always see.
pub(crate) const MEDIUM: u8 = 34;
pub(crate) const HIGH: u8 = 67;

/// `fa-volume_off` — the speaker with no waves, for the bottom third.
pub(crate) const OFF: &str = "\u{f026}";
/// `fa-volume_low` — one wave.
pub(crate) const LOW: &str = "\u{f027}";
/// `fa-volume_up` — two waves.
pub(crate) const UP: &str = "\u{f028}";
/// `fa-volume_xmark` — the crossed-out speaker, for a level nothing comes out at.
pub(crate) const MUTED: &str = "\u{eee8}";

/// Which speaker a level that is coming out wears.
pub(crate) const fn ramp(volume: u8) -> &'static str {
    if volume < MEDIUM {
        OFF
    } else if volume < HIGH {
        LOW
    } else {
        UP
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The thirds, at their own edges — which is the only place a ramp can be wrong.
    #[test]
    fn each_speaker_covers_a_third_of_the_range() {
        assert_eq!(ramp(0), OFF);
        assert_eq!(ramp(MEDIUM - 1), OFF);
        assert_eq!(ramp(MEDIUM), LOW);
        assert_eq!(ramp(HIGH - 1), LOW);
        assert_eq!(ramp(HIGH), UP);
        assert_eq!(ramp(100), UP);
    }

    /// Three distinct marks, or it is not a ramp.
    #[test]
    fn the_three_speakers_are_three_different_marks() {
        assert_ne!(OFF, LOW);
        assert_ne!(LOW, UP);
        assert_ne!(OFF, UP);
        assert_ne!(MUTED, OFF);
    }
}
