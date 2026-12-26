//! Pure body-markup sanitizing.
//!
//! Body text is untrusted sender input, so this module removes structure rather than trusting
//! it. Senders emit markup whether or not `body-markup` is advertised, so sanitizing is
//! unconditional: raw markup must never reach the renderer, where it would either display
//! literally or be reinterpreted.
//!
//! Styling is deliberately dropped rather than preserved. The renderer draws one style per text
//! run, so there is nothing that could apply bold or italic today; keeping the text and losing
//! the emphasis is strictly better than showing `<b>` to the user.

use std::ops::Range;

/// The whitelist is the specification's own, and nothing wider. Pango-only tags such as `s`,
/// `tt`, `small`, `big`, `br`, and `span` buy no real compatibility and only widen what this
/// parser has to reason about.
const STYLE_TAGS: [&str; 3] = ["b", "i", "u"];
const LINK_TAG: &str = "a";
const IMAGE_TAG: &str = "img";
/// Only schemes that cannot name a local resource or hand arbitrary input to a handler.
const ALLOWED_SCHEMES: [&str; 3] = ["http://", "https://", "mailto:"];
const MAX_LINKS: usize = 16;
const MAX_TARGET_BYTES: usize = 2 * 1024;

/// One hyperlink resolved to a byte range of the sanitized text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BodyLink {
    pub range: Range<usize>,
    pub target: String,
}

impl BodyLink {
    /// Creates one link only when its byte range and target are safe for both rendering and
    /// persistence. Every ingress uses this same boundary.
    pub(crate) fn new(body: &str, range: Range<usize>, target: String) -> Option<Self> {
        (range.start < range.end
            && range.end <= body.len()
            && body.is_char_boundary(range.start)
            && body.is_char_boundary(range.end)
            && Self::target_is_valid(&target))
        .then_some(Self { range, target })
    }

    pub(crate) fn is_valid_for(&self, body: &str) -> bool {
        Self::new(body, self.range.clone(), self.target.clone()).is_some()
    }

    pub(crate) fn target_is_valid(target: &str) -> bool {
        let lowered = target.to_ascii_lowercase();
        !target.is_empty()
            && target.len() <= MAX_TARGET_BYTES
            && ALLOWED_SCHEMES
                .iter()
                .any(|scheme| lowered.starts_with(scheme))
            && !target.contains(char::is_whitespace)
            && !target.contains('\0')
    }
}

/// Body text with every tag removed and every supported entity decoded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SanitizedBody {
    pub text: String,
    pub links: Vec<BodyLink>,
}

/// The schemes a bare address in plain text may carry.
///
/// Narrower than what an anchor may name. An anchor is something the sender wrote as a link on
/// purpose; this is a guess made about ordinary text, and a guess should reach for less.
const AUTOLINK_SCHEMES: [&str; 2] = ["https://", "http://"];

/// Trailing characters that end a sentence rather than an address.
///
/// A link at the end of a line is usually followed by punctuation belonging to the sentence, and
/// swallowing it hands a broken address to whatever opens it. Closing brackets go too, since
/// they are far more often the other half of an opening one than part of a path.
const TRAILING: [char; 10] = ['.', ',', ';', ':', '!', '?', ')', ']', '}', '"'];

/// Finds addresses somebody typed into the text rather than marked up as links.
///
/// The specification lets a body carry `<a href>`, and plenty of senders never use it: they put
/// the address in the message and expect whatever shows it to notice. One that is not noticed is
/// a link that cannot be opened, which is how a share arrives and goes nowhere.
///
/// Ranges already claimed by an anchor are left alone, so a marked-up link whose text happens to
/// be its own address is not found twice.
fn autolink(text: &str, seams: &[usize], links: &mut Vec<BodyLink>) {
    let mut index = 0;
    while index < text.len() {
        let Some((start, scheme)) = AUTOLINK_SCHEMES
            .iter()
            .filter_map(|scheme| text[index..].find(scheme).map(|at| (index + at, *scheme)))
            .min_by_key(|(at, _)| *at)
        else {
            return;
        };
        index = start + scheme.len();
        // Not an address if it is the tail of a longer word, which is what a scheme found in the
        // middle of one is.
        if text[..start]
            .chars()
            .next_back()
            .is_some_and(|previous| previous.is_alphanumeric())
        {
            continue;
        }
        let mut end = text[start..]
            .find(|character: char| character.is_whitespace() || character == '<')
            .map_or(text.len(), |at| start + at);
        // And no further than the first place a tag was taken out, since what follows it was
        // never part of the same run of text.
        if let Some(seam) = seams.iter().find(|seam| **seam > start) {
            end = end.min(*seam);
        }
        while end > index && text[..end].ends_with(TRAILING) {
            end -= text[..end].chars().next_back().map_or(0, char::len_utf8);
        }
        if end <= index {
            continue;
        }
        if links
            .iter()
            .any(|link| link.range.start < end && start < link.range.end)
        {
            index = end;
            continue;
        }
        // Through the same gate an anchor goes through, bound included. A bare address pushed
        // straight onto the list could carry a body past the store's limit, and the store
        // refused the whole record for it — seventeen links in one chat message was a history
        // that stopped being written for the rest of the session.
        push_link(links, text, start..end, text[start..end].to_owned());
        index = end;
    }
}

/// Removes markup from `raw`, keeping its text and any usable hyperlink targets.
pub(crate) fn sanitize(raw: &str) -> SanitizedBody {
    let mut text = String::with_capacity(raw.len());
    let mut links = Vec::new();
    let mut open_link: Option<(usize, String)> = None;
    // Where a tag stood before it was removed. Text either side of one was never adjacent, so an
    // address cannot run across it: a sender who wrote a link and then emphasised the next word
    // wrote two things, and joining them sends somebody somewhere they were never offered.
    let mut seams: Vec<usize> = Vec::new();
    let bytes = raw.as_bytes();
    let mut index = 0;

    while index < raw.len() {
        match bytes[index] {
            b'<' => match parse_tag(raw, index) {
                Some((tag, next)) => {
                    apply_tag(&tag, &mut text, &mut links, &mut open_link);
                    if seams.last() != Some(&text.len()) {
                        seams.push(text.len());
                    }
                    index = next;
                }
                // A `<` that starts no well-formed tag is ordinary text, not a parse failure.
                None => {
                    text.push('<');
                    index += 1;
                }
            },
            b'&' => {
                let (decoded, next) = decode_entity(raw, index);
                text.push_str(decoded);
                index = next;
            }
            // A line break is a wrap point, not a forced new line: Pango's own line budget only
            // caps lines produced by wrapping a single paragraph by width, never the number of
            // paragraphs a run of `\n` breaks it into, so a body a sender split across several
            // lines could otherwise draw past the card's fixed height no matter how tight the
            // budget passed at render time was. Collapsing every run of line breaks to one space
            // keeps the whole body one paragraph, where that budget actually holds.
            b'\r' => index += 1,
            b'\n' => {
                if !text.ends_with(' ') {
                    text.push(' ');
                }
                index += 1;
            }
            _ => {
                let character = raw[index..]
                    .chars()
                    .next()
                    .expect("index is a char boundary");
                text.push(character);
                index += character.len_utf8();
            }
        }
    }

    // An unclosed link still covers the text it opened over.
    if let Some((start, target)) = open_link {
        push_link(&mut links, &text, start..text.len(), target);
    }
    // After the markup rather than during it, so this looks at the text a person will read,
    // with entities decoded and tags gone. Where those tags stood is carried along, because the
    // text is now continuous across places it never was.
    autolink(&text, &seams, &mut links);
    SanitizedBody { text, links }
}

#[derive(Debug, PartialEq, Eq)]
enum Tag {
    StyleOpen,
    StyleClose,
    LinkOpen(Option<String>),
    LinkClose,
    Image(String),
    /// Any tag outside the whitelist. Its markers vanish and its text survives.
    Unknown,
}

fn apply_tag(
    tag: &Tag,
    text: &mut String,
    links: &mut Vec<BodyLink>,
    open_link: &mut Option<(usize, String)>,
) {
    match tag {
        Tag::StyleOpen | Tag::StyleClose | Tag::Unknown => {}
        Tag::LinkOpen(target) => {
            // A nested link cannot be represented as one range, so the outer one wins.
            if open_link.is_none()
                && let Some(target) = target
            {
                *open_link = Some((text.len(), target.clone()));
            }
        }
        Tag::LinkClose => {
            if let Some((start, target)) = open_link.take() {
                push_link(links, text, start..text.len(), target);
            }
        }
        Tag::Image(alt) => text.push_str(alt),
    }
}

/// A link with no text cannot be hit-tested, so it would only be an invisible target.
fn push_link(links: &mut Vec<BodyLink>, body: &str, range: Range<usize>, target: String) {
    if links.len() < MAX_LINKS
        && let Some(link) = BodyLink::new(body, range, target)
    {
        links.push(link);
    }
}

/// Parses one tag starting at `<`, returning it and the index just past its `>`.
fn parse_tag(raw: &str, start: usize) -> Option<(Tag, usize)> {
    let end = tag_end(raw, start)?;
    let inner = raw.get(start + 1..end)?.trim();
    let (closing, inner) = match inner.strip_prefix('/') {
        Some(rest) => (true, rest.trim_start()),
        None => (false, inner),
    };
    let inner = inner.strip_suffix('/').unwrap_or(inner);
    let name_length = inner
        .find(|character: char| !character.is_ascii_alphanumeric())
        .unwrap_or(inner.len());
    let name = inner[..name_length].to_ascii_lowercase();
    if name.is_empty() {
        return None;
    }
    let attributes = &inner[name_length..];
    let tag = match name.as_str() {
        _ if STYLE_TAGS.contains(&name.as_str()) => {
            if closing {
                Tag::StyleClose
            } else {
                Tag::StyleOpen
            }
        }
        LINK_TAG if closing => Tag::LinkClose,
        LINK_TAG => Tag::LinkOpen(link_target(attributes)),
        IMAGE_TAG if !closing => Tag::Image(attribute(attributes, "alt").unwrap_or_default()),
        _ => Tag::Unknown,
    };
    Some((tag, end + 1))
}

/// Finds the `>` that closes a tag, ignoring one inside a quoted attribute value.
fn tag_end(raw: &str, start: usize) -> Option<usize> {
    let mut quote = None;
    for (offset, byte) in raw.as_bytes()[start + 1..].iter().enumerate() {
        match (quote, byte) {
            (Some(open), byte) if *byte == open => quote = None,
            (Some(_), _) => {}
            (None, byte @ (b'"' | b'\'')) => quote = Some(*byte),
            (None, b'>') => return Some(start + 1 + offset),
            (None, b'<') => return None,
            (None, _) => {}
        }
    }
    None
}

/// Accepts a target only when it names a remote resource or a mail address. Everything else,
/// `file://` and any handler-specific scheme included, resolves to no link at all.
fn link_target(attributes: &str) -> Option<String> {
    let target = attribute(attributes, "href")?;
    BodyLink::target_is_valid(&target).then_some(target)
}

/// Reads one attribute value, decoding entities inside it. Query strings routinely arrive with
/// `&amp;` separators, so a raw value would be the wrong target.
fn attribute(attributes: &str, name: &str) -> Option<String> {
    let mut rest = attributes;
    loop {
        let position = rest.to_ascii_lowercase().find(name)?;
        let after = rest[position + name.len()..].trim_start();
        let boundary_before = position == 0
            || rest[..position]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
        if let Some(value) = after.strip_prefix('=')
            && boundary_before
        {
            return Some(read_value(value.trim_start()));
        }
        rest = &rest[position + name.len()..];
    }
}

fn read_value(value: &str) -> String {
    let raw = match value.chars().next() {
        Some(quote @ ('"' | '\'')) => {
            let rest = &value[quote.len_utf8()..];
            &rest[..rest.find(quote).unwrap_or(rest.len())]
        }
        _ => {
            let end = value.find(char::is_whitespace).unwrap_or(value.len());
            &value[..end]
        }
    };
    decode_entities(raw)
}

fn decode_entities(raw: &str) -> String {
    let mut decoded = String::with_capacity(raw.len());
    let mut index = 0;
    while index < raw.len() {
        if raw.as_bytes()[index] == b'&' {
            let (text, next) = decode_entity(raw, index);
            decoded.push_str(text);
            index = next;
        } else {
            let character = raw[index..]
                .chars()
                .next()
                .expect("index is a char boundary");
            decoded.push(character);
            index += character.len_utf8();
        }
    }
    decoded
}

/// Decodes the specification's five entities. An unknown or unterminated `&` survives as a
/// literal ampersand, because a bare `&` in a title is far more common than a real entity and
/// swallowing it would silently truncate the text.
fn decode_entity(raw: &str, start: usize) -> (&'static str, usize) {
    const ENTITIES: [(&str, &str); 5] = [
        ("&amp;", "&"),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&apos;", "'"),
    ];
    for (entity, decoded) in ENTITIES {
        if raw[start..].starts_with(entity) {
            return (decoded, start + entity.len());
        }
    }
    ("&", start + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(raw: &str) -> String {
        sanitize(raw).text
    }

    fn links(raw: &str) -> Vec<(String, String)> {
        let body = sanitize(raw);
        body.links
            .iter()
            .map(|link| {
                (
                    body.text[link.range.clone()].to_owned(),
                    link.target.clone(),
                )
            })
            .collect()
    }

    #[test]
    fn whitelisted_styling_keeps_its_text_and_drops_its_markers() {
        assert_eq!(text("<b>bold</b> and <i>italic</i>"), "bold and italic");
        assert_eq!(text("<u>underlined</u>"), "underlined");
        assert_eq!(text("<B>upper</B> <I>case</I>"), "upper case");
        assert_eq!(text("plain body"), "plain body");
    }

    #[test]
    fn line_breaks_collapse_to_a_single_space() {
        assert_eq!(text("line one\nline two"), "line one line two");
        // A blank line is two consecutive breaks; it must not leave two spaces behind.
        assert_eq!(text("line one\n\nline three"), "line one line three");
        assert_eq!(
            text("one\ntwo\nthree\nfour\nfive"),
            "one two three four five"
        );
        // CRLF: the carriage return is dropped outright, the line feed becomes the one space.
        assert_eq!(text("a\r\nb"), "a b");
    }

    #[test]
    fn tags_outside_the_whitelist_vanish_without_taking_their_text() {
        for raw in [
            "<s>struck</s>",
            "<tt>typed</tt>",
            "<small>small</small>",
            "<big>big</big>",
            "<span foreground='red'>colored</span>",
            "<script>alert(1)</script>",
            "<marquee>scrolling</marquee>",
        ] {
            let sanitized = text(raw);
            assert!(!sanitized.contains('<'), "{raw} left a tag behind");
            assert!(!sanitized.contains('>'), "{raw} left a tag behind");
        }
        assert_eq!(text("<span foreground='red'>colored</span>"), "colored");
        assert_eq!(text("<script>alert(1)</script>"), "alert(1)");
    }

    #[test]
    fn a_bare_ampersand_survives_instead_of_truncating_the_body() {
        // The single most common real-world case: an unescaped `&` in a title.
        assert_eq!(text("Rock & Roll"), "Rock & Roll");
        assert_eq!(text("Sales & Marketing & More"), "Sales & Marketing & More");
        assert_eq!(text("trailing &"), "trailing &");
        // An unknown or numeric entity is left alone rather than guessed at.
        assert_eq!(text("&nbsp;"), "&nbsp;");
        assert_eq!(text("&#38;"), "&#38;");
        assert_eq!(text("&amp"), "&amp");
    }

    #[test]
    fn the_five_specified_entities_decode() {
        assert_eq!(text("&amp;"), "&");
        assert_eq!(text("&lt;b&gt;"), "<b>");
        assert_eq!(text("&quot;quoted&quot;"), "\"quoted\"");
        assert_eq!(text("&apos;"), "'");
        // A decoded `<` is text, never markup: the renderer draws it literally.
        assert_eq!(text("&lt;script&gt;"), "<script>");
    }

    #[test]
    fn malformed_markup_degrades_to_text() {
        assert_eq!(text("1 < 2"), "1 < 2");
        assert_eq!(text("a > b"), "a > b");
        assert_eq!(text("unclosed <b tag"), "unclosed <b tag");
        assert_eq!(text("<>empty"), "<>empty");
        assert_eq!(text("<b>never closed"), "never closed");
        assert_eq!(text("stray </b> close"), "stray  close");
        assert_eq!(text("<<b>>nested"), "<>nested");
    }

    #[test]
    fn the_address_that_prompted_this_becomes_a_link() {
        // The real one, from a real notification that showed it as plain text.
        let Ok(url) = std::env::var("RHYVEN_LINK_SAMPLE") else {
            return;
        };
        let body = sanitize(&format!("Papo: {url}"));

        assert_eq!(
            body.links.first().map(|link| link.target.as_str()),
            Some(url.as_str())
        );
    }

    #[test]
    fn an_address_stops_where_a_tag_stood() {
        // Markup is removed before this looks at the text, so what a tag separated becomes
        // adjacent. A sender who wrote a link and then emphasised the next word wrote two
        // things, and joining them sends somebody to an address nobody offered.
        let body = sanitize("https://example.com/x<b>y</b>");

        assert_eq!(
            body.links.first().map(|link| link.target.as_str()),
            Some("https://example.com/x")
        );
    }

    #[test]
    fn an_address_typed_into_the_text_becomes_a_link() {
        // What arrives from senders that never use the markup at all: the address is simply in
        // the message, and a link nobody notices is a share that goes nowhere.
        let body = sanitize("mira esto https://www.dropbox.com/scl/fo/abc/DEF?rlkey=xyz&dl=0 dale");

        assert_eq!(body.links.len(), 1);
        assert_eq!(
            body.links[0].target,
            "https://www.dropbox.com/scl/fo/abc/DEF?rlkey=xyz&dl=0"
        );
        assert_eq!(
            &body.text[body.links[0].range.clone()],
            body.links[0].target
        );
    }

    #[test]
    fn a_sentence_that_ends_after_an_address_keeps_its_punctuation_out_of_it() {
        // A full stop after a link belongs to the sentence, and handing it to whatever opens the
        // address gives it one that does not exist.
        for written in [
            "see https://example.com/x.",
            "see https://example.com/x,",
            "see (https://example.com/x)",
            "see https://example.com/x!?",
        ] {
            let body = sanitize(written);
            assert_eq!(
                body.links.first().map(|link| link.target.as_str()),
                Some("https://example.com/x"),
                "{written:?} kept the wrong end"
            );
        }
    }

    #[test]
    fn a_scheme_in_the_middle_of_a_word_is_not_an_address() {
        assert!(sanitize("xhttps://example.com").links.is_empty());
        assert!(sanitize("nothttp://example.com").links.is_empty());
    }

    #[test]
    fn an_address_already_marked_up_is_not_found_a_second_time() {
        let body = sanitize("<a href='https://example.com'>https://example.com</a>");

        assert_eq!(body.links.len(), 1);
        assert_eq!(body.links[0].target, "https://example.com");
    }

    #[test]
    fn a_scheme_this_shell_will_not_open_stays_plain_text() {
        // The anchor path refuses these; a guess made about ordinary text should refuse at least
        // as much, since nothing said they were meant to be opened at all.
        assert!(sanitize("file:///etc/passwd").links.is_empty());
        assert!(sanitize("ftp://example.com/x").links.is_empty());
        assert!(sanitize("javascript:alert(1)").links.is_empty());
    }

    #[test]
    fn only_remote_and_mail_schemes_become_links() {
        assert_eq!(
            links("<a href='https://example.com'>site</a>"),
            vec![("site".to_owned(), "https://example.com".to_owned())]
        );
        assert_eq!(
            links("<a href=\"http://example.com/x\">x</a>"),
            vec![("x".to_owned(), "http://example.com/x".to_owned())]
        );
        assert_eq!(
            links("<a href='mailto:someone@example.com'>mail</a>"),
            vec![("mail".to_owned(), "mailto:someone@example.com".to_owned())]
        );

        // A rejected scheme still keeps its text; it simply cannot be opened.
        for raw in [
            "<a href='file:///etc/passwd'>local</a>",
            "<a href='javascript:alert(1)'>script</a>",
            "<a href='ftp://example.com'>ftp</a>",
            "<a href='/relative/path'>relative</a>",
            "<a>no target</a>",
        ] {
            assert!(links(raw).is_empty(), "{raw} produced a link");
            assert!(!text(raw).is_empty());
        }
    }

    #[test]
    fn link_ranges_address_the_sanitized_text() {
        let body = sanitize("see <a href='https://example.com'><b>the site</b></a> now");

        assert_eq!(body.text, "see the site now");
        assert_eq!(body.links.len(), 1);
        assert_eq!(&body.text[body.links[0].range.clone()], "the site");
        assert_eq!(body.links[0].target, "https://example.com");
    }

    #[test]
    fn a_link_ranges_stays_correct_across_a_collapsed_line_break() {
        // The line break before the link shrinks by one byte ('\n' to ' ' is length-neutral,
        // but this proves the range still lands on the link text and nothing before it).
        let body = sanitize("first line\n<a href='https://example.com'>the site</a>");

        assert_eq!(body.text, "first line the site");
        assert_eq!(&body.text[body.links[0].range.clone()], "the site");
    }

    #[test]
    fn link_targets_decode_their_query_separators() {
        assert_eq!(
            links("<a href='https://example.com/?a=1&amp;b=2'>q</a>"),
            vec![("q".to_owned(), "https://example.com/?a=1&b=2".to_owned())]
        );
        // A `>` inside a quoted value must not end the tag early.
        assert_eq!(
            links("<a href='https://example.com/?a=>'>q</a>"),
            vec![("q".to_owned(), "https://example.com/?a=>".to_owned())]
        );
    }

    #[test]
    fn hostile_link_shapes_produce_no_target() {
        for raw in [
            "<a href='https://exa mple.com'>spaced</a>",
            "<a data-href='https://example.com'>decoy</a>",
            "<a hrefx='https://example.com'>decoy</a>",
        ] {
            assert!(links(raw).is_empty(), "{raw} produced a link");
        }
        // An over-long target is refused whole rather than truncated into a different address.
        let long = format!(
            "<a href='https://example.com/{}'>x</a>",
            "a".repeat(MAX_TARGET_BYTES)
        );
        assert!(links(&long).is_empty());
    }

    #[test]
    fn body_link_validation_rejects_invalid_ranges_and_targets() {
        let body = "éclair";
        assert!(BodyLink::new(body, 0..2, "https://example.com".into()).is_some());
        for range in [0..0, Range { start: 2, end: 1 }, 0..body.len() + 1, 1..2] {
            assert!(BodyLink::new(body, range, "https://example.com".into()).is_none());
        }
        for target in [
            "",
            "file:///tmp/local",
            "javascript:alert(1)",
            "https://exa mple.com",
            "https://example.com/\nnext",
            "https://example.com/\0tail",
        ] {
            assert!(BodyLink::new(body, 0..2, target.into()).is_none());
        }
        assert!(BodyLink::new(body, 0..2, "HTTP://example.com".into()).is_some());
        assert!(BodyLink::new(body, 0..2, "mailto:user@example.com".into()).is_some());
    }

    #[test]
    fn links_are_bounded_and_never_empty() {
        assert!(links("<a href='https://example.com'></a>").is_empty());

        let many: String = (0..MAX_LINKS + 5)
            .map(|index| format!("<a href='https://example.com/{index}'>l</a>"))
            .collect();

        assert_eq!(links(&many).len(), MAX_LINKS);
    }

    #[test]
    fn bare_addresses_are_bounded_the_same_as_anchors() {
        // Found by a chat message carrying seventeen links: anchors were capped and addresses
        // were not, and the store refused the record for it — which stopped every save after.
        let many: String = (0..MAX_LINKS + 5)
            .map(|index| format!("https://example.com/{index} "))
            .collect();

        assert_eq!(links(&many).len(), MAX_LINKS);
    }

    #[test]
    fn a_nested_link_keeps_the_outer_target() {
        let body = sanitize(
            "<a href='https://outer.example'>out <a href='https://inner.example'>in</a></a>",
        );

        assert_eq!(body.text, "out in");
        assert_eq!(body.links.len(), 1);
        assert_eq!(body.links[0].target, "https://outer.example");
    }

    #[test]
    fn an_unclosed_link_still_covers_the_text_it_opened() {
        let body = sanitize("before <a href='https://example.com'>tail");

        assert_eq!(body.text, "before tail");
        assert_eq!(&body.text[body.links[0].range.clone()], "tail");
    }

    #[test]
    fn images_degrade_to_their_alt_text() {
        assert_eq!(
            text("<img src='/home/user/secret.png' alt='a photo'/>"),
            "a photo"
        );
        assert_eq!(text("<img src='https://example.com/x.png'/>"), "");
        // The source is never shown: it is often a local path.
        assert!(!text("<img src='/home/user/secret.png' alt='ok'/>").contains("secret"));
    }

    #[test]
    fn multibyte_text_keeps_its_characters_and_ranges() {
        let body = sanitize("ñandú <a href='https://example.com'>enlace ✓</a>");

        assert_eq!(body.text, "ñandú enlace ✓");
        assert_eq!(&body.text[body.links[0].range.clone()], "enlace ✓");
        assert_eq!(text("<b>日本語</b>"), "日本語");
    }
}
