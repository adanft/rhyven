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

/// A theme the user can choose, by the name it is stored under.
///
/// A closed set rather than an open registry. Every palette here is authored against the same
/// role vocabulary and asserted for contrast, which a name pointing at an arbitrary file could
/// not be — and a shell whose text can become unreadable is worse than one with fewer themes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ThemeId {
    CatppuccinMocha,
    CatppuccinLatte,
}

impl ThemeId {
    /// Every selectable theme, in the order a chooser lists them.
    pub(crate) const ALL: [Self; 2] = [Self::CatppuccinMocha, Self::CatppuccinLatte];

    /// The name this theme persists as. Stable: it is written to disk, so renaming one silently
    /// resets every user who had it selected.
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::CatppuccinMocha => "catppuccin-mocha",
            Self::CatppuccinLatte => "catppuccin-latte",
        }
    }

    /// What a chooser shows. Separate from [`Self::key`] on purpose — one is a stored identifier
    /// and the other is prose, and tying them together makes the stored form a hostage to
    /// wording.
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::CatppuccinLatte => "Catppuccin Latte",
        }
    }

    pub(crate) fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|candidate| candidate.key() == name.trim())
    }

    pub(crate) const fn palette(self) -> Palette {
        match self {
            Self::CatppuccinMocha => Palette::CATPPUCCIN_MOCHA,
            Self::CatppuccinLatte => Palette::CATPPUCCIN_LATTE,
        }
    }

    /// The complete theme. Metrics are shared across every palette: a theme changes what the
    /// shell looks like, never how big it is, so switching one never reflows a layout.
    pub(crate) const fn theme(self) -> Theme {
        Theme {
            palette: self.palette(),
            metrics: Metrics::DEFAULT,
        }
    }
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

    #[test]
    fn every_theme_has_a_distinct_stored_key_and_a_distinct_palette() {
        // A duplicate key would silently make one theme unreachable; a duplicate palette would
        // make a chooser offer the same appearance twice.
        for (index, theme) in ThemeId::ALL.iter().enumerate() {
            for other in &ThemeId::ALL[index + 1..] {
                assert_ne!(theme.key(), other.key());
                assert_ne!(theme.label(), other.label());
                assert_ne!(theme.palette(), other.palette());
            }
        }
    }

    #[test]
    fn a_stored_key_round_trips_back_to_its_own_theme() {
        for theme in ThemeId::ALL {
            assert_eq!(ThemeId::parse(theme.key()), Some(theme));
            assert_eq!(
                ThemeId::parse(theme.key()).map(ThemeId::theme),
                Some(theme.theme())
            );
        }
        // Whitespace from a hand-edited settings file is not a different theme.
        assert_eq!(
            ThemeId::parse("  catppuccin-latte \n"),
            Some(ThemeId::CatppuccinLatte)
        );
    }

    #[test]
    fn an_unknown_name_still_leaves_the_shell_drawing_something() {
        // A settings file written by a newer build, or edited by hand, must not stop the shell
        // from rendering.
        assert!(ThemeId::parse("nonexistent").is_none());
        assert!(ThemeId::parse("").is_none());
        // Whatever the stored name, a resolver falls back to something drawable.
        assert_eq!(
            ThemeId::parse("nonexistent").map_or(Theme::DEFAULT, ThemeId::theme),
            Theme::DEFAULT
        );
    }

    #[test]
    fn switching_theme_never_changes_a_size() {
        // A theme changes what the shell looks like, never how big it is — otherwise choosing one
        // would reflow every layout in the process.
        for theme in ThemeId::ALL {
            assert_eq!(theme.theme().metrics, Metrics::DEFAULT);
        }
    }

    #[test]
    fn the_default_is_one_of_the_selectable_themes() {
        // Otherwise the chooser would open with nothing highlighted.
        assert!(
            ThemeId::ALL
                .iter()
                .any(|theme| theme.theme() == Theme::DEFAULT)
        );
    }
}
