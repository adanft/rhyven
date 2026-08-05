//! The one place Wayface decides what things look like.
//!
//! A theme is a palette plus a size vocabulary. Features read roles and ladder steps from it and
//! never write a hex or a magic number of their own, which is what lets a whole shell change
//! appearance from a single value.
//!
//! It is a plain value, not a global. Wayface's scenes are pure functions of their inputs, and a
//! mutable global appearance would quietly become an input none of them declared — untestable,
//! and impossible to vary per output later. Passing a theme costs a reference and keeps both
//! doors open.

pub(crate) mod metrics;
pub(crate) mod palette;

pub(crate) use metrics::Metrics;
pub(crate) use palette::Palette;

/// A complete appearance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Theme {
    pub palette: Palette,
    pub metrics: Metrics,
}

impl Theme {
    /// What Wayface draws with when nothing has been configured.
    pub(crate) const DEFAULT: Self = Self {
        palette: Palette::CATPPUCCIN_MOCHA,
        metrics: Metrics::DEFAULT,
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_is_the_dark_palette_on_the_default_sizes() {
        assert_eq!(Theme::DEFAULT.palette, Palette::CATPPUCCIN_MOCHA);
        assert_eq!(Theme::DEFAULT.metrics, Metrics::DEFAULT);
    }

    #[test]
    fn a_theme_is_a_plain_value_that_can_be_swapped_wholesale() {
        // Copy, not a handle into shared mutable state: the day a second palette is selectable,
        // nothing about how a scene reads its theme has to change.
        let swapped = Theme {
            palette: Palette::CATPPUCCIN_MOCHA,
            ..Theme::DEFAULT
        };

        assert_eq!(swapped, Theme::DEFAULT);
    }
}
