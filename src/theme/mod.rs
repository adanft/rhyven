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

pub(crate) mod catalogue;
pub(crate) mod catalogue_file;
pub(crate) mod metrics;
pub(crate) mod palette;

pub(crate) use catalogue::{Catalogue, CatalogueTheme};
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

/// The contrast ratio between two colours, as accessibility guidance defines it.
///
/// Lives here rather than in a test so one definition answers both questions: whether a palette
/// compiled into the shell is readable, and whether one that arrived at run time may be offered
/// at all.
pub(crate) fn contrast(a: crate::shared::ui::Color, b: crate::shared::ui::Color) -> f32 {
    let (first, second) = (relative_luminance(a), relative_luminance(b));
    let (lighter, darker) = if first > second {
        (first, second)
    } else {
        (second, first)
    };
    (lighter + 0.05) / (darker + 0.05)
}

/// Relative luminance, the measure contrast ratios are defined against.
pub(crate) fn relative_luminance(color: crate::shared::ui::Color) -> f32 {
    let channel = |value: f32| {
        if value <= 0.039_28 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(color.red) + 0.7152 * channel(color.green) + 0.0722 * channel(color.blue)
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
    RosePine,
    AyuDark,
    Aura,
    HackTheBox,
    AuroraX,
    Palenight,
    OneDark,
    KanagawaWave,
    KanagawaDragon,
    AtomOneLight,
    KanagawaLotus,
}

impl ThemeId {
    /// Every selectable theme, in the order a chooser lists them.
    pub(crate) const ALL: [Self; 13] = [
        Self::CatppuccinMocha,
        Self::RosePine,
        Self::AyuDark,
        Self::Aura,
        Self::HackTheBox,
        Self::AuroraX,
        Self::Palenight,
        Self::OneDark,
        Self::KanagawaWave,
        Self::KanagawaDragon,
        // The light themes sit together at the end, where the reference catalogue puts them.
        // Latte used to sit second because it was the first palette written after the default,
        // which is a fact about how this shell was built rather than about how anyone browses it.
        Self::CatppuccinLatte,
        Self::AtomOneLight,
        Self::KanagawaLotus,
    ];

    /// The name this theme persists as. Stable: it is written to disk, so renaming one silently
    /// resets every user who had it selected.
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::CatppuccinMocha => "catppuccin-mocha",
            Self::CatppuccinLatte => "catppuccin-latte",
            Self::RosePine => "rose-pine",
            Self::AyuDark => "ayu-dark",
            Self::Aura => "aura",
            Self::HackTheBox => "hack-the-box",
            Self::AuroraX => "aurora-x",
            Self::Palenight => "palenight",
            Self::OneDark => "one-dark",
            Self::KanagawaWave => "kanagawa-wave",
            Self::KanagawaDragon => "kanagawa-dragon",
            Self::AtomOneLight => "atom-one-light",
            Self::KanagawaLotus => "kanagawa-lotus",
        }
    }

    /// What a chooser shows. Separate from [`Self::key`] on purpose — one is a stored identifier
    /// and the other is prose, and tying them together makes the stored form a hostage to
    /// wording.
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::CatppuccinLatte => "Catppuccin Latte",
            Self::RosePine => "Rose Pine",
            Self::AyuDark => "Ayu Dark",
            Self::Aura => "Aura",
            Self::HackTheBox => "Hack The Box",
            Self::AuroraX => "Aurora X",
            Self::Palenight => "Palenight",
            Self::OneDark => "One Dark",
            Self::KanagawaWave => "Kanagawa Wave",
            Self::KanagawaDragon => "Kanagawa Dragon",
            Self::AtomOneLight => "Atom One Light",
            Self::KanagawaLotus => "Kanagawa Lotus",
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
            Self::RosePine => Palette::ROSE_PINE,
            Self::AyuDark => Palette::AYU_DARK,
            Self::Aura => Palette::AURA,
            Self::HackTheBox => Palette::HACK_THE_BOX,
            Self::AuroraX => Palette::AURORA_X,
            Self::Palenight => Palette::PALENIGHT,
            Self::OneDark => Palette::ONE_DARK,
            Self::KanagawaWave => Palette::KANAGAWA_WAVE,
            Self::KanagawaDragon => Palette::KANAGAWA_DRAGON,
            Self::AtomOneLight => Palette::ATOM_ONE_LIGHT,
            Self::KanagawaLotus => Palette::KANAGAWA_LOTUS,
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
                ThemeId::parse(theme.key()).map(ThemeId::palette),
                Some(theme.palette())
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
    }

    #[test]
    fn switching_theme_never_changes_a_size() {
        // A theme changes what the shell looks like, never how big it is — otherwise choosing one
        // would reflow every layout in the process.
        for theme in Catalogue::built_in().themes() {
            assert_eq!(theme.theme().metrics, Metrics::DEFAULT);
        }
    }

    #[test]
    fn every_theme_keeps_its_text_readable() {
        // Most palettes here are imported rather than hand-tuned, so this is what stops a bad
        // import from shipping a theme whose text disappears into its own background. 4.5:1 is
        // the ratio accessibility guidance asks of body text.
        for theme in ThemeId::ALL {
            let palette = theme.palette();
            for (role, colour) in [("text", palette.text), ("text_muted", palette.text_muted)] {
                let ratio = contrast(colour, palette.background);
                assert!(
                    ratio >= 4.5,
                    "{} draws {role} at {ratio:.1}:1 on its own background",
                    theme.key()
                );
            }
            // An accent has to be tellable from the surface it sits on, even if it is not body
            // text: a switch nobody can see is off is not a switch.
            assert!(
                contrast(palette.primary, palette.background) >= 3.0,
                "{} has a primary that vanishes into its background",
                theme.key()
            );
            // And whatever is written on an accent has to survive it.
            assert!(
                contrast(palette.on_accent, palette.primary) >= 4.5,
                "{} writes unreadably on its own accent",
                theme.key()
            );
        }
    }

    #[test]
    fn the_light_themes_are_offered_together_at_the_end() {
        // The order is the chooser's order, and browsing a gallery means comparing things that
        // look alike. A light theme second, between two dark ones, is one the eye reads as a
        // mistake in the list rather than as a choice.
        let catalogue = Catalogue::built_in();
        let first_light = catalogue
            .themes()
            .iter()
            .position(|theme| !theme.is_dark())
            .expect("the set has a light theme");

        assert!(
            catalogue.themes()[first_light..]
                .iter()
                .all(|theme| !theme.is_dark())
        );
        assert!(
            catalogue.themes()[..first_light]
                .iter()
                .all(CatalogueTheme::is_dark)
        );
    }

    #[test]
    fn a_themes_darkness_comes_from_its_own_backdrop() {
        // Derived rather than declared, so it cannot disagree with the palette it describes.
        let catalogue = Catalogue::built_in();
        assert!(
            catalogue
                .find("catppuccin-mocha")
                .expect("a built-in")
                .is_dark()
        );
        assert!(
            !catalogue
                .find("catppuccin-latte")
                .expect("a built-in")
                .is_dark()
        );
        // Every theme lands on one side or the other, and the set has both.
        assert!(catalogue.themes().iter().any(CatalogueTheme::is_dark));
        assert!(catalogue.themes().iter().any(|theme| !theme.is_dark()));
    }

    #[test]
    fn the_default_is_one_of_the_selectable_themes() {
        // Otherwise the chooser would open with nothing highlighted.
        assert!(
            Catalogue::built_in()
                .themes()
                .iter()
                .any(|theme| theme.theme() == Theme::DEFAULT)
        );
    }
}
