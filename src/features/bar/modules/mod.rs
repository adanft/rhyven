//! Per-module presentation policy: what each bar module's glyph is, how its reading is
//! formatted, and at what point that reading stops being ordinary.
//!
//! This is the one place a domain fact becomes something drawable. [`super::layout`] places
//! modules without knowing what any of them mean, and [`super::model`] holds only the value types
//! the two exchange — so a threshold or a glyph choice has exactly one home: the file named for
//! the module it presents.
//!
//! Every function is pure and takes its reading as an argument. Nothing here reads a clock, a
//! socket, or a file. Modules that share a rule share a file — the two loads share their tint
//! thresholds, the two endpoints their formatting — and the one helper two files share lives
//! here, beside the assembly that spans modules.

mod audio;
mod backlight;
mod battery;
mod bluetooth;
mod clock;
mod control_center;
mod date;
mod load;
mod media;
mod notifications;
mod power_profile;
mod temperature;
mod throughput;
mod tray;
mod wifi;
mod window_title;

pub(crate) use audio::{microphone, sound};
pub(crate) use backlight::backlight;
pub(crate) use battery::battery;
pub(crate) use bluetooth::bluetooth;
pub(crate) use clock::clock;
pub(crate) use control_center::control_center;
pub(crate) use date::date;
pub(crate) use load::{processor, ram};
pub(crate) use media::media;
pub(crate) use notifications::notifications;
pub(crate) use power_profile::power_profile;
pub(crate) use temperature::temperature;
pub(crate) use throughput::network_throughput;
pub(crate) use tray::tray;
pub(crate) use wifi::wifi;
pub(crate) use window_title::window_title;

use super::model::{IndicatorState, ModuleContent};

/// Which of a nine-step ramp a percentage falls in, 0% landing on the first step.
pub(super) fn ramp_glyph(levels: &[&'static str; 9], percentage: u8) -> &'static str {
    let index = (usize::from(percentage) * levels.len()).div_ceil(100);
    levels[index.saturating_sub(1).min(levels.len() - 1)]
}

/// The date and the indicator, in this shell's own reading order: the indicator on the reading
/// plate, the date alone at the edge.
///
/// A pool contribution — where either actually sits is the lane's decision, and a lane that names
/// neither draws neither. The order here only keeps the tests that borrow this pair as a lane
/// honest about the lane this shell ships: the layout's narrow-bar guarantee protects whatever a
/// lane puts last, and this shell puts the date there.
pub(crate) fn right_edge(
    formatted_date: &str,
    indicator: Option<IndicatorState>,
) -> Vec<ModuleContent> {
    let mut modules: Vec<ModuleContent> = indicator.map(notifications).into_iter().collect();
    modules.push(date(formatted_date));
    modules
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ramp_glyph_fills_across_the_whole_range_without_leaving_the_array() {
        // The maths, held against a ramp of its own: the arrays that ride it live with the
        // battery and the backlight, and any nine steps prove the same property.
        const STEPS: [&str; 9] = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];
        // Every percentage must land on a glyph — the ends included, which is where an
        // off-by-one index would either underflow or run past the array.
        for percentage in 0..=100_u8 {
            assert!(STEPS.contains(&ramp_glyph(&STEPS, percentage)));
        }
        assert_eq!(ramp_glyph(&STEPS, 0), STEPS[0]);
        assert_eq!(ramp_glyph(&STEPS, 100), STEPS[STEPS.len() - 1]);
        // The glyph advances as the reading does.
        assert_ne!(ramp_glyph(&STEPS, 40), ramp_glyph(&STEPS, 90));
    }
}
