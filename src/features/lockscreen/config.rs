//! When the screen locks, as the person running this shell wrote it down.
//!
//! Two questions, and neither of them is about what the lock screen looks like: after how long a
//! quiet stretch the screen covers itself, and whether the machine waits for it before sleeping.
//! Both are policy belonging to the lock, which is why they live beside the model and the layout
//! rather than in the runtime that happens to enforce them — the resident service reads this and
//! acts on it, and `rhyven lock` never sees it at all.
//!
//! An absent file is [`SessionConfig::standard`], which is what this shell did before there was a
//! file: lock after ten quiet minutes, and hold sleep off until the screen is covered. A key this
//! shell does not know costs that key and is reported; the rest of the file still counts. The
//! asymmetry is the same one the bar's own parser makes — a refused file loses every choice the
//! person made and looks exactly like being ignored.

use crate::shared::i18n::Language;

/// Far past any session policy anybody writes. Read before parsing, so a replaced file is
/// refused whole rather than half-read.
pub(crate) const MAX_BYTES: usize = 4096;

/// Longest font family name accepted in `[appearance].font_family`.
pub(crate) const MAX_FONT_FAMILY_CHARS: usize = 128;

/// The longest quiet stretch this shell will wait through, in minutes: a full day.
///
/// Bounded rather than clamped silently, because a number past this is a typo — somebody meant
/// minutes and wrote seconds, or added a digit — and a lock screen that never appears is exactly
/// what they will not notice until it matters.
pub(crate) const MAX_IDLE_MINUTES: u32 = 24 * 60;

/// This shell's own answer: ten minutes.
const STANDARD_IDLE_MINUTES: u32 = 10;

/// Shell configuration persisted in `rhyven.toml` (`[appearance]` and `[session]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionConfig {
    /// Minutes of no activity before the screen covers itself. Zero means never.
    idle_lock_minutes: u32,
    /// Whether sleep waits for the screen to be covered.
    lock_before_suspend: bool,
    /// User-selected interface language.
    language: Language,
    /// Optional preferred UI font family prepended ahead of Rhyven's symbol/emoji fallbacks.
    font_family: Option<String>,
}

impl SessionConfig {
    /// What this shell does with no file to read.
    pub(crate) const fn standard() -> Self {
        Self {
            idle_lock_minutes: STANDARD_IDLE_MINUTES,
            lock_before_suspend: true,
            language: Language::En,
            font_family: None,
        }
    }

    /// Constructs a bounded session lock policy with default appearance settings.
    #[cfg(test)]
    pub(crate) const fn new(idle_lock_minutes: u32, lock_before_suspend: bool) -> Self {
        let clamped = if idle_lock_minutes > MAX_IDLE_MINUTES {
            MAX_IDLE_MINUTES
        } else {
            idle_lock_minutes
        };
        Self {
            idle_lock_minutes: clamped,
            lock_before_suspend,
            language: Language::En,
            font_family: None,
        }
    }

    /// Returns a copy with updated lock-policy values while preserving appearance settings.
    pub(crate) fn with_session_policy(
        mut self,
        idle_lock_minutes: u32,
        lock_before_suspend: bool,
    ) -> Self {
        self.idle_lock_minutes = idle_lock_minutes.min(MAX_IDLE_MINUTES);
        self.lock_before_suspend = lock_before_suspend;
        self
    }

    /// Returns a copy with updated appearance settings (`language` and sanitized `font_family`).
    pub(crate) fn with_appearance(
        mut self,
        language: Language,
        font_family: Option<String>,
    ) -> Self {
        self.language = language;
        self.font_family = font_family.and_then(|raw| sanitize_font_family(&raw).ok().flatten());
        self
    }

    /// Minutes of inactivity before the screen covers itself (`0` disables idle locking).
    pub(crate) const fn idle_lock_minutes(&self) -> u32 {
        self.idle_lock_minutes
    }

    /// The timeout to ask the compositor for, in milliseconds, or `None` when idle locking is off.
    ///
    /// `None` rather than a zero timeout: the protocol reads zero as *notify as soon as the seat
    /// is inactive*, which is the opposite of not wanting to be notified, so the disabled case
    /// has to be the absence of a notification rather than one with a small number in it.
    pub(crate) fn idle_timeout_ms(&self) -> Option<u32> {
        // Bounded above at a day, so the multiplication is nowhere near overflowing.
        (self.idle_lock_minutes > 0).then(|| self.idle_lock_minutes * 60 * 1000)
    }

    /// Whether sleep should wait for the screen to be covered.
    pub(crate) const fn lock_before_suspend(&self) -> bool {
        self.lock_before_suspend
    }

    /// Active interface language.
    pub(crate) const fn language(&self) -> Language {
        self.language
    }

    /// Custom UI font family, or `None` when using Rhyven's default stack.
    pub(crate) fn font_family(&self) -> Option<&str> {
        self.font_family.as_deref()
    }
}

/// Validates a single Pango UI font family name for `rhyven.toml` and `FontDescription`.
///
/// Rejects control characters, quotes, backslashes, and commas (which Pango treats as family-list
/// separators) so one configured family cannot alter fallback order or break TOML round-tripping.
pub(crate) fn sanitize_font_family(raw: &str) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > MAX_FONT_FAMILY_CHARS {
        return Err(format!(
            "`font_family` exceeds {MAX_FONT_FAMILY_CHARS} characters"
        ));
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_control() || matches!(ch, ',' | '"' | '\\'))
    {
        return Err("`font_family` contains unsupported characters".into());
    }
    Ok(Some(trimmed.to_owned()))
}

/// Serializes a [`SessionConfig`] into the bounded TOML subset [`parse`] accepts.
pub(crate) fn format(config: &SessionConfig) -> String {
    let mut out = String::new();
    if config.language != Language::En || config.font_family.is_some() {
        out.push_str("[appearance]\n");
        out.push_str(&format!("language = \"{}\"\n", config.language.code()));
        if let Some(family) = config.font_family() {
            out.push_str(&format!("font_family = \"{family}\"\n"));
        }
        out.push('\n');
    }
    out.push_str(&format!(
        "[session]\nidle_lock_minutes = {}\nlock_before_suspend = {}\n",
        config.idle_lock_minutes(),
        config.lock_before_suspend(),
    ));
    out
}

/// Reads a `[session]` table, and says what it could not use.
///
/// A bounded subset of TOML written by hand, the way the bar's own file is read: this project
/// ships no third-party crates, and the two settings here are a table header, a key, and a value.
pub(crate) fn parse(text: &str) -> (SessionConfig, Vec<String>) {
    let mut complaints = Vec::new();
    if text.len() > MAX_BYTES {
        complaints.push(format!("rhyven.toml is larger than {MAX_BYTES} bytes"));
        return (SessionConfig::standard(), complaints);
    }

    let mut config = SessionConfig::standard();
    let mut table: Option<String> = None;

    for (number, raw) in text.lines().enumerate() {
        let line = number + 1;
        let content = strip_comment(raw).trim();
        if content.is_empty() {
            continue;
        }

        if let Some(name) = content
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            table = Some(name.trim().to_owned());
            continue;
        }

        let Some((key, value)) = content.split_once('=') else {
            complaints.push(format!("line {line}: not a table header or a key"));
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        match table.as_deref() {
            Some("session") => apply_session(key, value, line, &mut config, &mut complaints),
            Some("appearance") => apply_appearance(key, value, line, &mut config, &mut complaints),
            _ => complaints.push(format!(
                "line {line}: `{key}` is outside [session] and was ignored"
            )),
        }
    }

    (config, complaints)
}

fn apply_session(
    key: &str,
    value: &str,
    line: usize,
    config: &mut SessionConfig,
    complaints: &mut Vec<String>,
) {
    match key {
        "idle_lock_minutes" => match value.parse::<u32>() {
            Ok(minutes) if minutes <= MAX_IDLE_MINUTES => config.idle_lock_minutes = minutes,
            Ok(minutes) => complaints.push(format!(
                "line {line}: `idle_lock_minutes = {minutes}` is past {MAX_IDLE_MINUTES}"
            )),
            Err(_) => complaints.push(format!(
                "line {line}: `idle_lock_minutes` wants a whole number of minutes, not `{value}`"
            )),
        },
        "lock_before_suspend" => match value {
            "true" => config.lock_before_suspend = true,
            "false" => config.lock_before_suspend = false,
            _ => complaints.push(format!(
                "line {line}: `lock_before_suspend` wants true or false, not `{value}`"
            )),
        },
        _ => complaints.push(format!("line {line}: `{key}` is not a [session] setting")),
    }
}

fn apply_appearance(
    key: &str,
    value: &str,
    line: usize,
    config: &mut SessionConfig,
    complaints: &mut Vec<String>,
) {
    match key {
        "language" => match parse_quoted_string(value) {
            Some(raw) => match Language::parse(raw) {
                Some(language) => config.language = language,
                None => complaints.push(format!(
                    "line {line}: `language` wants \"en\" or \"es\", not `{value}`"
                )),
            },
            None => complaints.push(format!(
                "line {line}: `language` wants a quoted string, not `{value}`"
            )),
        },
        "font_family" => match parse_quoted_string(value) {
            Some(raw) => match sanitize_font_family(raw) {
                Ok(family) => config.font_family = family,
                Err(reason) => complaints.push(format!("line {line}: {reason}")),
            },
            None => complaints.push(format!(
                "line {line}: `font_family` wants a quoted string, not `{value}`"
            )),
        },
        _ => complaints.push(format!(
            "line {line}: `{key}` is not an [appearance] setting"
        )),
    }
}

fn parse_quoted_string(value: &str) -> Option<&str> {
    value.strip_prefix('"')?.strip_suffix('"')
}

fn strip_comment(line: &str) -> &str {
    let mut quoted = false;
    for (index, character) in line.char_indices() {
        match character {
            '"' => quoted = !quoted,
            '#' if !quoted => return &line[..index],
            _ => {}
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_file_at_all_is_ten_minutes_and_a_wait_for_sleep() {
        let standard = SessionConfig::standard();
        assert_eq!(standard.idle_timeout_ms(), Some(600_000));
        assert!(standard.lock_before_suspend());
    }

    #[test]
    fn an_empty_file_says_exactly_what_no_file_says() {
        let (config, complaints) = parse("");
        assert_eq!(config, SessionConfig::standard());
        assert!(complaints.is_empty());
    }

    #[test]
    fn both_settings_are_read() {
        let (config, complaints) =
            parse("[session]\nidle_lock_minutes = 3\nlock_before_suspend = false\n");
        assert_eq!(config.idle_timeout_ms(), Some(180_000));
        assert!(!config.lock_before_suspend());
        assert!(complaints.is_empty(), "{complaints:?}");
    }

    /// Zero is not a very short timeout. The protocol would read it as one.
    #[test]
    fn zero_minutes_is_no_notification_rather_than_an_immediate_one() {
        let (config, complaints) = parse("[session]\nidle_lock_minutes = 0\n");
        assert_eq!(config.idle_timeout_ms(), None);
        assert!(complaints.is_empty(), "{complaints:?}");
        // And the other setting is untouched by it: not locking on idle says nothing about sleep.
        assert!(config.lock_before_suspend());
    }

    #[test]
    fn a_timeout_past_a_day_is_refused_and_the_standard_stands() {
        let (config, complaints) = parse("[session]\nidle_lock_minutes = 100000\n");
        assert_eq!(config.idle_timeout_ms(), Some(600_000));
        assert_eq!(complaints.len(), 1);
        assert!(complaints[0].contains("past 1440"), "{complaints:?}");
    }

    #[test]
    fn a_word_where_a_number_belongs_costs_that_key_and_nothing_else() {
        let (config, complaints) =
            parse("[session]\nidle_lock_minutes = soon\nlock_before_suspend = false\n");
        assert_eq!(config.idle_timeout_ms(), Some(600_000));
        assert!(!config.lock_before_suspend(), "the rest of the file counts");
        assert_eq!(complaints.len(), 1);
    }

    #[test]
    fn a_word_where_a_yes_or_no_belongs_is_refused_the_same_way() {
        let (config, complaints) = parse("[session]\nlock_before_suspend = yes\n");
        assert!(config.lock_before_suspend());
        assert_eq!(complaints.len(), 1);
    }

    #[test]
    fn an_unknown_key_costs_that_key_and_is_reported() {
        let (config, complaints) =
            parse("[session]\nidle_lock_minutes = 5\nlock_on_lid_close = true\n");
        assert_eq!(config.idle_timeout_ms(), Some(300_000));
        assert_eq!(complaints.len(), 1);
        assert!(
            complaints[0].contains("lock_on_lid_close"),
            "{complaints:?}"
        );
    }

    #[test]
    fn a_setting_outside_the_table_is_ignored_and_said_so() {
        let (config, complaints) = parse("idle_lock_minutes = 5\n");
        assert_eq!(config.idle_timeout_ms(), Some(600_000));
        assert_eq!(complaints.len(), 1);
        assert!(
            complaints[0].contains("outside [session]"),
            "{complaints:?}"
        );
    }

    #[test]
    fn comments_and_blank_lines_are_not_settings() {
        let (config, complaints) = parse(
            "# how this session locks\n\n[session]\nidle_lock_minutes = 2  # two is plenty\n",
        );
        assert_eq!(config.idle_timeout_ms(), Some(120_000));
        assert!(complaints.is_empty(), "{complaints:?}");
    }

    #[test]
    fn a_line_that_is_neither_a_header_nor_a_key_is_reported() {
        let (config, complaints) = parse("[session]\nidle_lock_minutes\n");
        assert_eq!(config, SessionConfig::standard());
        assert_eq!(complaints.len(), 1);
    }

    /// A file too large is refused whole, before it is parsed: the cap exists so a replaced file
    /// cannot be read into memory, and half-applying one would be worse than ignoring it.
    #[test]
    fn a_file_past_the_cap_is_refused_whole() {
        let padding = " ".repeat(MAX_BYTES);
        let (config, complaints) = parse(&format!("[session]\nidle_lock_minutes = 1\n{padding}"));
        assert_eq!(config, SessionConfig::standard());
        assert_eq!(complaints.len(), 1);
        assert!(complaints[0].contains("larger than"), "{complaints:?}");
    }

    #[test]
    fn format_round_trips_every_session_policy_boundary() {
        for config in [
            SessionConfig::standard(),
            SessionConfig::new(0, false),
            SessionConfig::new(1, true),
            SessionConfig::new(MAX_IDLE_MINUTES, false),
            SessionConfig::new(MAX_IDLE_MINUTES + 99, true),
            SessionConfig::standard().with_appearance(Language::Es, Some("Inter".into())),
            SessionConfig::new(15, false)
                .with_appearance(Language::En, Some("JetBrains Mono".into())),
            SessionConfig::new(0, true).with_appearance(Language::Es, None),
        ] {
            let text = format(&config);
            assert!(text.len() <= MAX_BYTES);
            let (parsed, complaints) = parse(&text);
            assert!(complaints.is_empty(), "{complaints:?}\n{text}");
            assert_eq!(parsed, config);
        }
    }

    #[test]
    fn appearance_settings_validate_language_and_font_family_without_losing_session() {
        let (config, complaints) = parse(
            "[appearance]\nlanguage = \"es\"\nfont_family = \"Inter, Serif\"\n\n[session]\nidle_lock_minutes = 5\n",
        );
        assert_eq!(config.language(), Language::Es);
        assert_eq!(config.font_family(), None);
        assert_eq!(config.idle_lock_minutes(), 5);
        assert_eq!(complaints.len(), 1);

        let (bad_lang, complaints) =
            parse("[appearance]\nlanguage = \"de\"\nfont_family = \"Noto Sans\"\n");
        assert_eq!(bad_lang.language(), Language::En);
        assert_eq!(bad_lang.font_family(), Some("Noto Sans"));
        assert_eq!(complaints.len(), 1);
    }
}
