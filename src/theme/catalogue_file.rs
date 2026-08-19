//! Reading a theme catalogue written in the reference rice's own format.
//!
//! Its vocabulary is smaller than this shell's, so five roles are derived rather than read. The
//! derivation is not invented here: it is exactly what the palettes compiled into this shell
//! already use, checked role for role against all thirteen of them.
//!
//! Deliberately strict. This parses one shape — an object of objects of strings — and refuses
//! everything else rather than guessing. A theme file is small, hand-edited, and the cost of
//! misreading one is a shell painted in colours nobody chose.

use super::catalogue::CatalogueTheme;
use super::palette::Palette;
use crate::shared::ui::Color;

/// The alpha a scrim draws at. The reference vocabulary names no scrim, and a panel's backdrop
/// has to dim what is behind it by more on a dark theme than on a light one — dimming a pale
/// desktop as hard as a dark one turns it grey rather than recessed.
const DARK_SCRIM: f32 = 0.45;
const LIGHT_SCRIM: f32 = 0.35;
/// Far past any catalogue anyone writes. The file is read into memory before it is parsed, so
/// the bound is what stops a replaced file from being read at all rather than being rejected.
pub(crate) const MAX_BYTES: usize = 256 * 1024;
/// How deep this parser is willing to go. The shape is fixed at two levels, so anything deeper
/// is a file this format does not describe.
const MAX_DEPTH: usize = 2;

/// Every field a theme must name. Read in this order so a file missing one is told which.
const REQUIRED: [&str; 12] = [
    "displayName",
    "primary",
    "on_primary",
    "secondary",
    "tertiary",
    "error",
    "surface",
    "on_surface",
    "surface_variant",
    "on_surface_variant",
    "outline",
    "hover",
];

/// Reads a whole catalogue, or says what stopped it.
///
/// Order is preserved: the file is a list its author put in an order, and a chooser that sorted
/// it would be overruling them.
pub(crate) fn parse(text: &str) -> Result<Vec<CatalogueTheme>, String> {
    if text.len() > MAX_BYTES {
        return Err(format!(
            "the theme catalogue is larger than the {MAX_BYTES} bytes this shell will read"
        ));
    }
    let mut scanner = Scanner::new(text);
    scanner.skip_space();
    scanner.expect('{')?;
    let mut themes = Vec::new();
    // An empty catalogue still has to reach the trailing check below: `{}}` is not a catalogue
    // with nothing in it, it is a file this format does not describe.
    if !scanner.try_close('}')? {
        loop {
            let key = scanner.string()?;
            scanner.skip_space();
            scanner.expect(':')?;
            let fields = scanner.object_of_strings()?;
            themes.push(theme_from(&key, &fields)?);
            scanner.skip_space();
            if scanner.try_close('}')? {
                break;
            }
            scanner.expect(',')?;
            scanner.skip_space();
        }
    }
    scanner.skip_space();
    if scanner.rest().is_empty() {
        Ok(themes)
    } else {
        Err("the theme catalogue has more after its last theme".to_owned())
    }
}

/// Builds one palette out of the fields a theme named.
///
/// The five roles the reference vocabulary has no word for come from the roles it does: the
/// strong edge and the subtle text are the midpoint of the outline and the muted text, and the
/// two states it never names — a caution and a success — take the accents nearest them. This is
/// the same derivation the built-in palettes were imported under, not a new one.
fn theme_from(key: &str, fields: &Fields) -> Result<CatalogueTheme, String> {
    for field in REQUIRED {
        if !fields.iter().any(|(name, _)| name == field) {
            return Err(format!("{key} names no {field}"));
        }
    }
    let colour = |name: &str| -> Result<(u8, u8, u8), String> {
        let value = fields
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| value.as_str())
            .unwrap_or_default();
        hex(value).ok_or_else(|| format!("{key} gives {name} as `{value}`, which is not #rrggbb"))
    };
    let label = fields
        .iter()
        .find(|(field, _)| field == "displayName")
        .map(|(_, value)| value.clone())
        .unwrap_or_default();
    let outline = colour("outline")?;
    let muted = colour("on_surface_variant")?;
    let edge = midpoint(outline, muted);
    // The reference names no floor of its own on every theme, so a catalogue without one sits
    // its panels on its own surface rather than on a colour this shell invented.
    let background = match fields.iter().find(|(field, _)| field == "shadow") {
        Some((_, value)) => hex(value)
            .ok_or_else(|| format!("{key} gives shadow as `{value}`, which is not #rrggbb"))?,
        None => colour("surface")?,
    };
    let palette = Palette {
        background: rgb(background),
        surface: rgb(colour("surface")?),
        surface_raised: rgb(colour("surface_variant")?),
        surface_hover: rgb(outline),
        scrim: scrim(background),
        border: rgb(outline),
        border_strong: rgb(edge),
        text: rgb(colour("on_surface")?),
        text_muted: rgb(muted),
        text_subtle: rgb(edge),
        on_accent: rgb(colour("on_primary")?),
        primary: rgb(colour("primary")?),
        secondary: rgb(colour("hover")?),
        info: rgb(colour("tertiary")?),
        success: rgb(colour("hover")?),
        warning: rgb(colour("secondary")?),
        danger: rgb(colour("error")?),
    };
    Ok(CatalogueTheme::new(key.to_owned(), label, palette))
}

fn rgb((red, green, blue): (u8, u8, u8)) -> Color {
    Color::srgb8(red, green, blue)
}

fn midpoint(a: (u8, u8, u8), b: (u8, u8, u8)) -> (u8, u8, u8) {
    (
        ((u16::from(a.0) + u16::from(b.0)) / 2) as u8,
        ((u16::from(a.1) + u16::from(b.1)) / 2) as u8,
        ((u16::from(a.2) + u16::from(b.2)) / 2) as u8,
    )
}

fn scrim(background: (u8, u8, u8)) -> Color {
    let dark = super::relative_luminance(rgb(background)) < 0.5;
    Color::rgba(0.0, 0.0, 0.0, if dark { DARK_SCRIM } else { LIGHT_SCRIM })
}

fn hex(value: &str) -> Option<(u8, u8, u8)> {
    let digits = value.strip_prefix('#')?;
    if digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let pair = |at: usize| u8::from_str_radix(&digits[at..at + 2], 16).ok();
    Some((pair(0)?, pair(2)?, pair(4)?))
}

type Fields = Vec<(String, String)>;

/// A cursor over the text, which only ever moves forward.
struct Scanner<'a> {
    text: &'a str,
    at: usize,
    depth: usize,
}

impl<'a> Scanner<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            at: 0,
            depth: 0,
        }
    }

    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn skip_space(&mut self) {
        while let Some(c) = self.peek() {
            if c.is_ascii_whitespace() {
                self.at += c.len_utf8();
            } else {
                break;
            }
        }
    }

    fn expect(&mut self, expected: char) -> Result<(), String> {
        self.skip_space();
        match self.peek() {
            Some(found) if found == expected => {
                self.at += expected.len_utf8();
                Ok(())
            }
            Some(found) => Err(format!(
                "the theme catalogue has `{found}` where `{expected}` belongs"
            )),
            None => Err(format!("the theme catalogue ends before its `{expected}`")),
        }
    }

    /// Consumes a closing brace when it is the next thing, so an empty or finished object can be
    /// told from one with another entry in it.
    fn try_close(&mut self, closing: char) -> Result<bool, String> {
        self.skip_space();
        match self.peek() {
            Some(found) if found == closing => {
                self.at += closing.len_utf8();
                Ok(true)
            }
            Some(_) => Ok(false),
            None => Err("the theme catalogue ends unclosed".to_owned()),
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.expect('"')?;
        let mut out = String::new();
        loop {
            let Some(c) = self.peek() else {
                return Err("the theme catalogue ends inside a name".to_owned());
            };
            self.at += c.len_utf8();
            match c {
                '"' => return Ok(out),
                '\\' => {
                    let Some(escaped) = self.peek() else {
                        return Err("the theme catalogue ends inside an escape".to_owned());
                    };
                    self.at += escaped.len_utf8();
                    match escaped {
                        '"' | '\\' | '/' => out.push(escaped),
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'r' => out.push('\r'),
                        // Rejected rather than decoded. Nothing in a theme file needs one, and a
                        // half-implemented one that dropped surrogate pairs would corrupt exactly
                        // the names it was added to carry.
                        other => {
                            return Err(format!(
                                "the theme catalogue uses the `\\{other}` escape, which this shell does not read"
                            ));
                        }
                    }
                }
                _ => out.push(c),
            }
        }
    }

    /// One theme's fields. Every value is a string: this format has no numbers, no lists, and no
    /// objects below this level, so anything else is a file describing something else.
    fn object_of_strings(&mut self) -> Result<Fields, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("the theme catalogue nests deeper than a catalogue can".to_owned());
        }
        self.expect('{')?;
        let mut fields = Fields::new();
        if self.try_close('}')? {
            self.depth -= 1;
            return Ok(fields);
        }
        loop {
            self.skip_space();
            let name = self.string()?;
            self.expect(':')?;
            self.skip_space();
            if self.peek() != Some('"') {
                return Err(format!("the value of {name} is not text"));
            }
            let value = self.string()?;
            if fields.iter().any(|(held, _)| *held == name) {
                return Err(format!("{name} is given twice in one theme"));
            }
            fields.push((name, value));
            if self.try_close('}')? {
                self.depth -= 1;
                return Ok(fields);
            }
            self.expect(',')?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeId;

    /// The reference's own entry for one theme, verbatim.
    const ROSE_PINE: &str = r##"{
        "rose-pine": {
            "displayName": "Rose Pine",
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

    #[test]
    fn the_reference_format_reads_back_as_the_palette_this_shell_ships() {
        // The whole point of reading this format: the palettes compiled in were imported under
        // exactly this derivation, so re-deriving one has to land on the same colours. If it
        // does not, the mapping has drifted from the import it claims to reproduce.
        let themes = parse(ROSE_PINE).expect("the reference format parses");

        assert_eq!(themes.len(), 1);
        assert_eq!(themes[0].key(), "rose-pine");
        assert_eq!(themes[0].label(), "Rose Pine");
        assert_eq!(themes[0].palette(), ThemeId::RosePine.palette());
    }

    #[test]
    fn a_theme_missing_a_role_names_the_role_rather_than_failing_vaguely() {
        for absent in [
            "primary",
            "on_primary",
            "surface",
            "on_surface",
            "surface_variant",
            "on_surface_variant",
            "outline",
            "hover",
            "tertiary",
            "secondary",
            "error",
            "displayName",
        ] {
            let text = ROSE_PINE.replace(&format!("\"{absent}\""), "\"unused_field\"");
            let error = parse(&text).expect_err("a theme missing a role is refused");
            assert!(
                error.contains(absent),
                "{absent} was dropped and the message said `{error}`"
            );
        }
    }

    #[test]
    fn a_colour_that_is_not_a_colour_is_refused_rather_than_guessed_at() {
        for bad in ["#c4a7e", "#c4a7e77", "c4a7e7", "rebeccapurple", ""] {
            let text = ROSE_PINE.replace("#c4a7e7", bad);
            assert!(
                parse(&text).is_err(),
                "`{bad}` was read as a colour instead of refused"
            );
        }
    }

    #[test]
    fn nothing_but_an_object_of_objects_of_text_is_read() {
        // Refused rather than skipped. A file this shape does not describe is a file describing
        // something else, and picking the parts that happen to fit would paint a shell out of
        // whatever a different tool's config happened to have.
        for text in [
            "",
            "[]",
            "{",
            "{}}",
            r#"{"a": 1}"#,
            r#"{"a": ["b"]}"#,
            r#"{"a": {"b": {"c": "d"}}}"#,
            r#"{"a": {"b": 3}}"#,
            r#"{"a": {"b": "c", "b": "d"}}"#,
            r#"{"a": {"displayName": "A"}} trailing"#,
        ] {
            assert!(parse(text).is_err(), "`{text}` was read as a catalogue");
        }
        // An empty catalogue parses; whether it may be offered is the catalogue's own question.
        assert_eq!(parse("{}"), Ok(Vec::new()));
    }

    #[test]
    fn a_catalogue_larger_than_the_bound_is_refused_before_it_is_parsed() {
        let huge = format!("{{{}}}", " ".repeat(MAX_BYTES));
        assert!(parse(&huge).is_err());
    }
}
