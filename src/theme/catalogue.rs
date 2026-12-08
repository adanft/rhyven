//! The set of themes this shell can be set to.
//!
//! A list rather than a closed enum, because the set is no longer only what was compiled in. What
//! is compiled in is still the answer whenever anything else fails to be one: those palettes are
//! authored against this module's own role vocabulary and asserted for readability, and a shell
//! whose text can disappear into its own background is worse than one with fewer themes.
//!
//! That is why nothing here trusts what it is handed. A catalogue that came from outside is
//! checked before it can be shown, and what a failed check costs depends on what failed: a theme
//! nobody could read is dropped on its own, while a catalogue that contradicts itself is refused
//! whole — see [`Catalogue::validated`].

use super::{Metrics, Palette, Theme, ThemeId, catalogue_file, contrast};

/// The ratio accessibility guidance asks of body text.
const READABLE_TEXT: f32 = 4.5;
/// What an accent has to reach against the surface it sits on. Lower than body text on purpose:
/// an accent is a mark rather than something to read, but a switch nobody can see is off is not
/// a switch.
const VISIBLE_ACCENT: f32 = 3.0;
/// More than any chooser can show and far more than anyone authors by hand. A bound rather than
/// a limit anyone will meet: the file is read into memory before it is checked.
const MAX_THEMES: usize = 64;
/// Upper bound on a stored theme identifier (`~/.config/rhyven/theme` and `rhyven.lua`).
const MAX_KEY_BYTES: usize = 64;
/// Upper bound on a theme's chooser label.
const MAX_LABEL_BYTES: usize = 128;

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_KEY_BYTES
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn valid_label(label: &str) -> bool {
    !label.trim().is_empty()
        && label.len() <= MAX_LABEL_BYTES
        && !label.chars().any(char::is_control)
}

/// One selectable theme: what it is stored as, what a chooser shows, and what it paints with.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CatalogueTheme {
    key: String,
    label: String,
    palette: Palette,
}

impl CatalogueTheme {
    pub(crate) fn new(key: String, label: String, palette: Palette) -> Self {
        Self {
            key,
            label,
            palette,
        }
    }

    /// The name this theme persists as. Stable across renames of what a chooser shows: one is a
    /// stored identifier and the other is prose.
    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    pub(crate) fn label(&self) -> &str {
        &self.label
    }

    pub(crate) fn palette(&self) -> Palette {
        self.palette
    }

    /// The complete theme. Metrics are shared across every palette: a theme changes what the
    /// shell looks like, never how big it is, so switching one never reflows a layout.
    pub(crate) fn theme(&self) -> Theme {
        Theme {
            palette: self.palette,
            metrics: Metrics::DEFAULT,
        }
    }

    /// Whether this theme is dark, measured from its own backdrop rather than declared.
    pub(crate) fn is_dark(&self) -> bool {
        super::relative_luminance(self.palette.background) < 0.5
    }

    /// Why this theme cannot be offered, or nothing.
    fn defect(&self) -> Option<String> {
        if !valid_key(&self.key) {
            return Some(format!(
                "theme key {:?} must be 1..={MAX_KEY_BYTES} ASCII letters, digits, `.`, `_`, or `-`",
                self.key
            ));
        }
        if !valid_label(&self.label) {
            return Some(format!(
                "{} has an empty, oversized, or control-character label",
                self.key
            ));
        }
        for (role, colour) in [
            ("text", self.palette.text),
            ("text_muted", self.palette.text_muted),
        ] {
            let ratio = contrast(colour, self.palette.background);
            if ratio < READABLE_TEXT {
                return Some(format!(
                    "{} draws {role} at {ratio:.1}:1 on its own background",
                    self.key
                ));
            }
        }
        if contrast(self.palette.primary, self.palette.background) < VISIBLE_ACCENT {
            return Some(format!("{} has an accent that vanishes into it", self.key));
        }
        if contrast(self.palette.on_accent, self.palette.primary) < READABLE_TEXT {
            return Some(format!("{} writes unreadably on its own accent", self.key));
        }
        None
    }
}

/// Every theme a chooser may offer, in the order it offers them.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Catalogue {
    themes: Vec<CatalogueTheme>,
}

impl Catalogue {
    /// The themes compiled into the shell.
    ///
    /// Always valid, and always what the shell falls back to. Built rather than stored, so the
    /// enum stays the single place a built-in palette is named.
    pub(crate) fn built_in() -> Self {
        Self {
            themes: ThemeId::ALL
                .into_iter()
                .map(|id| {
                    CatalogueTheme::new(id.key().to_owned(), id.label().to_owned(), id.palette())
                })
                .collect(),
        }
    }

    /// Builds a catalogue out of entries that came from outside, along with a line for each
    /// theme that had to be left out of it — or says why none of it could be used.
    ///
    /// What a defect costs depends on what it is. A theme whose text nobody could read has a
    /// correct half to keep: every other theme in the file. Dropping the one and naming it beats
    /// refusing all thirteen because the twelfth is off by a tenth of a contrast point.
    ///
    /// A catalogue that contradicts itself does not. Two themes stored under one name leave
    /// nothing able to say which of them a stored name meant, so that one is refused whole.
    pub(crate) fn validated(themes: Vec<CatalogueTheme>) -> Result<(Self, Vec<String>), String> {
        if themes.len() > MAX_THEMES {
            return Err(format!(
                "it offers {} themes, past the {MAX_THEMES} this shell will hold",
                themes.len()
            ));
        }
        for (index, theme) in themes.iter().enumerate() {
            for other in &themes[index + 1..] {
                if other.key == theme.key {
                    return Err(format!("two themes are stored as {:?}", theme.key));
                }
                if other.label == theme.label {
                    return Err(format!("two themes are both shown as {:?}", theme.label));
                }
            }
        }
        let mut dropped = Vec::new();
        let kept: Vec<_> = themes
            .into_iter()
            .filter(|theme| match theme.defect() {
                Some(defect) => {
                    dropped.push(defect);
                    false
                }
                None => true,
            })
            .collect();
        if kept.is_empty() {
            return Err("it offers no theme this shell can show".to_owned());
        }
        Ok((Self { themes: kept }, dropped))
    }

    /// Reads a catalogue written in the reference rice's own format.
    pub(crate) fn parse(text: &str) -> Result<(Self, Vec<String>), String> {
        Self::validated(catalogue_file::parse(text)?)
    }

    pub(crate) fn themes(&self) -> &[CatalogueTheme] {
        &self.themes
    }

    pub(crate) fn find(&self, key: &str) -> Option<&CatalogueTheme> {
        let key = key.trim();
        self.themes.iter().find(|theme| theme.key == key)
    }

    /// What to show when the stored theme is not in this catalogue.
    ///
    /// The first entry, which is deterministic rather than merely defined: a catalogue is a
    /// list in the order its author chose, and the head of it is the one they put first.
    pub(crate) fn first(&self) -> &CatalogueTheme {
        self.themes
            .first()
            .expect("a validated catalogue holds at least one theme")
    }

    /// The theme stored under `key`, or the fallback when it names nothing here.
    pub(crate) fn resolve(&self, key: Option<&str>) -> &CatalogueTheme {
        key.and_then(|key| self.find(key)).unwrap_or(self.first())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::ui::Color;

    #[test]
    fn the_name_this_theme_used_to_persist_as_still_lands_on_it() {
        // Its key was `catppuccin-mocha` before it was renamed to match the reference. A key is
        // written to disk, so renaming one usually resets whoever had it selected — this one
        // does not, because an unknown name falls to the catalogue's first entry and this theme
        // is that entry. Pinned down here so a reordering cannot quietly change that.
        let catalogue = Catalogue::built_in();

        assert!(catalogue.find("catppuccin-mocha").is_none());
        assert_eq!(
            catalogue.resolve(Some("catppuccin-mocha")).key(),
            "catppuccin"
        );
    }

    fn sample(key: &str, label: &str) -> CatalogueTheme {
        CatalogueTheme::new(key.to_owned(), label.to_owned(), Palette::CATPPUCCIN_MOCHA)
    }

    #[test]
    fn what_is_compiled_in_is_always_a_catalogue() {
        let built_in = Catalogue::built_in();

        // The fallback has to be valid by construction. If it ever were not, every other path
        // here would have nothing left to fall back to.
        // Nothing dropped, and nothing refused: if the fallback ever failed its own check,
        // every other path here would have nothing left to fall back to.
        assert_eq!(
            Catalogue::validated(built_in.themes().to_vec()),
            Ok((built_in.clone(), Vec::new()))
        );
        assert_eq!(built_in.themes().len(), ThemeId::ALL.len());
        assert_eq!(built_in.first().key(), ThemeId::ALL[0].key());
        assert_eq!(
            built_in.find("catppuccin").map(CatalogueTheme::palette),
            Some(ThemeId::CatppuccinMocha.palette())
        );
        assert_eq!(built_in.find("nothing-stored-here"), None);
    }

    #[test]
    fn an_ambiguous_catalogue_is_refused_whole_rather_than_half_kept() {
        // Neither half is the right one to keep: nothing can tell which of the two a stored name
        // meant, and a chooser showing one name twice is worse than one showing the built-ins.
        assert!(
            Catalogue::validated(vec![sample("one", "One"), sample("one", "Another")]).is_err()
        );
        assert!(Catalogue::validated(vec![sample("one", "One"), sample("two", "One")]).is_err());
        // Nothing left to show is not a catalogue either, however it got that way.
        assert!(Catalogue::validated(Vec::new()).is_err());
        assert!(Catalogue::validated(vec![sample("  ", "Blank")]).is_err());
        assert!(Catalogue::validated(vec![sample("blank", "  ")]).is_err());
    }

    #[test]
    fn a_theme_whose_text_disappears_never_reaches_a_chooser() {
        // The reason this is a check and not only a test: the built-ins are asserted at build
        // time, and a catalogue that arrives at run time has nothing asserting anything about it.
        let unreadable = CatalogueTheme::new(
            "fog".to_owned(),
            "Fog".to_owned(),
            Palette {
                text: Color::srgb8(0x20, 0x20, 0x20),
                ..Palette::CATPPUCCIN_MOCHA
            },
        );
        assert!(Catalogue::validated(vec![unreadable.clone()]).is_err());

        // But only that one. A theme off by a tenth of a contrast point is not a reason to
        // refuse the twelve beside it that are fine — it is a reason to say which one went.
        let (kept, dropped) =
            Catalogue::validated(vec![unreadable, sample("clear", "Clear")]).expect("the rest");
        assert_eq!(kept.themes().len(), 1);
        assert_eq!(kept.first().key(), "clear");
        assert_eq!(dropped.len(), 1);
        assert!(dropped[0].contains("fog"));

        let invisible_accent = CatalogueTheme::new(
            "ink".to_owned(),
            "Ink".to_owned(),
            Palette {
                primary: Color::srgb8(0x12, 0x12, 0x1c),
                ..Palette::CATPPUCCIN_MOCHA
            },
        );
        assert!(Catalogue::validated(vec![invisible_accent]).is_err());

        let unreadable_accent = CatalogueTheme::new(
            "wash".to_owned(),
            "Wash".to_owned(),
            Palette {
                on_accent: Color::srgb8(0xd0, 0xd0, 0xf0),
                ..Palette::CATPPUCCIN_MOCHA
            },
        );
        assert!(Catalogue::validated(vec![unreadable_accent]).is_err());
    }

    #[test]
    fn a_stored_name_that_is_gone_resolves_somewhere_deterministic() {
        // A theme can be removed from a catalogue between one run and the next. Landing on the
        // head of the list is a choice its author made; landing nowhere is a panel with no
        // colours at all.
        let catalogue = Catalogue::built_in();

        assert_eq!(catalogue.resolve(None), catalogue.first());
        assert_eq!(catalogue.resolve(Some("deleted")), catalogue.first());
        assert_eq!(
            catalogue.resolve(Some(" rose-pine ")).key(),
            ThemeId::RosePine.key()
        );
    }

    #[test]
    fn unsafe_theme_keys_and_control_labels_are_rejected() {
        for bad_key in [
            "",
            " ",
            "dark\nos.execute('id')",
            "dark\r\nreturn {}",
            "has space",
            "quote\"key",
            "slash/key",
            &"a".repeat(MAX_KEY_BYTES + 1),
        ] {
            assert!(
                Catalogue::validated(vec![sample(bad_key, "Bad")]).is_err(),
                "expected key {bad_key:?} to be rejected"
            );
        }

        // Valid identifier shapes and Unicode prose labels still pass.
        let (kept, dropped) = Catalogue::validated(vec![
            sample("dark\nos.execute('id')", "Injected"),
            sample("my_theme.v2-dark", "Café Oscuro"),
        ])
        .expect("valid sibling survives a dropped unsafe key");
        assert_eq!(kept.themes().len(), 1);
        assert_eq!(kept.first().key(), "my_theme.v2-dark");
        assert_eq!(dropped.len(), 1);

        // Control characters in JSON-escaped keys are refused end-to-end through `parse`.
        let injected_json = r##"{
            "dark\nos.execute('id')": {
                "displayName": "Injected",
                "primary": "#c4a7e7",
                "on_primary": "#191724",
                "secondary": "#f6c177",
                "on_secondary": "#191724",
                "tertiary": "#9ccfd8",
                "on_tertiary": "#191724",
                "error": "#eb6f92",
                "on_error": "#191724",
                "surface": "#1f1d2e",
                "on_surface": "#e0def4",
                "surface_variant": "#26233a",
                "on_surface_variant": "#908caa",
                "outline": "#403d52",
                "shadow": "#191724",
                "hover": "#ebbcba",
                "on_hover": "#191724"
            }
        }"##;
        assert!(Catalogue::parse(injected_json).is_err());

        for bad_label in ["", "  ", "Line\nBreak", "Carriage\rReturn", "Null\0Byte"] {
            assert!(
                Catalogue::validated(vec![sample("valid-key", bad_label)]).is_err(),
                "expected label {bad_label:?} to be rejected"
            );
        }
    }
}
