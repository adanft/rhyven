//! The small JSON boundary used by Hyprland snapshots, not a configuration format.
//!
//! Validate the whole reply before exposing fields. Unknown fields remain harmless values;
//! field lookups never descend into another object or interpret quoted text as structure.

use std::borrow::Cow;

const MAX_DEPTH: usize = 32;
const MAX_VALUES: usize = 65_536;

#[derive(Debug)]
pub(super) enum Value<'a> {
    Object(Vec<(Cow<'a, str>, Self)>),
    Array(Vec<Self>),
    String(Cow<'a, str>),
    Number(&'a str),
    Bool(bool),
    Null,
}

impl<'a> Value<'a> {
    pub(super) fn parse(text: &'a str) -> Option<Self> {
        if text.len() > super::MAX_REPLY_BYTES {
            return None;
        }
        let mut reader = Reader {
            text,
            at: 0,
            values: 0,
        };
        let value = reader.value(0)?;
        reader.space();
        (reader.at == text.len()).then_some(value)
    }

    pub(super) fn array(&self) -> Option<&[Self]> {
        match self {
            Self::Array(values) => Some(values),
            _ => None,
        }
    }

    pub(super) fn get(&self, key: &str) -> Option<&Self> {
        let Self::Object(fields) = self else {
            return None;
        };
        let mut matches = fields.iter().filter(|(name, _)| name == key);
        let (_, value) = matches.next()?;
        // Duplicate keys have no unambiguous meaning, including escaped spellings of a key.
        matches.next().is_none().then_some(value)
    }

    pub(super) fn string(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    pub(super) fn integer(&self) -> Option<i32> {
        match self {
            Self::Number(value) => value.parse().ok(),
            _ => None,
        }
    }

    pub(super) fn unsigned(&self) -> Option<u32> {
        match self {
            Self::Number(value) => value.parse().ok(),
            _ => None,
        }
    }

    pub(super) fn boolean(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
    values: usize,
}

impl<'a> Reader<'a> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.at += 1;
        }
    }

    fn take(&mut self, byte: u8) -> bool {
        self.space();
        if self.peek() != Some(byte) {
            return false;
        }
        self.at += 1;
        true
    }

    fn value(&mut self, depth: usize) -> Option<Value<'a>> {
        if depth > MAX_DEPTH || self.values >= MAX_VALUES {
            return None;
        }
        self.values += 1;
        self.space();
        Some(match self.peek()? {
            b'{' => {
                self.at += 1;
                let mut fields = Vec::new();
                if !self.take(b'}') {
                    loop {
                        let key = self.string()?;
                        if !self.take(b':') {
                            return None;
                        }
                        fields.push((key, self.value(depth + 1)?));
                        if self.take(b'}') {
                            break;
                        }
                        if !self.take(b',') {
                            return None;
                        }
                    }
                }
                Value::Object(fields)
            }
            b'[' => {
                self.at += 1;
                let mut values = Vec::new();
                if !self.take(b']') {
                    loop {
                        values.push(self.value(depth + 1)?);
                        if self.take(b']') {
                            break;
                        }
                        if !self.take(b',') {
                            return None;
                        }
                    }
                }
                Value::Array(values)
            }
            b'"' => Value::String(self.string()?),
            b'-' | b'0'..=b'9' => Value::Number(self.number()?),
            _ => {
                let (word, value) = match self.peek()? {
                    b't' => ("true", Value::Bool(true)),
                    b'f' => ("false", Value::Bool(false)),
                    b'n' => ("null", Value::Null),
                    _ => return None,
                };
                if !self.text[self.at..].starts_with(word) {
                    return None;
                }
                self.at += word.len();
                value
            }
        })
    }

    fn number(&mut self) -> Option<&'a str> {
        let start = self.at;
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        match self.peek()? {
            b'0' => self.at += 1,
            b'1'..=b'9' => {
                self.digits()?;
            }
            _ => return None,
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            self.digits()?;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            self.digits()?;
        }
        Some(&self.text[start..self.at])
    }

    fn digits(&mut self) -> Option<()> {
        let start = self.at;
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.at += 1;
        }
        (self.at > start).then_some(())
    }

    fn string(&mut self) -> Option<Cow<'a, str>> {
        if !self.take(b'"') {
            return None;
        }
        let start = self.at;
        let mut decoded: Option<String> = None;
        loop {
            match self.peek()? {
                b'"' => {
                    let raw = &self.text[start..self.at];
                    self.at += 1;
                    return Some(decoded.map_or(Cow::Borrowed(raw), Cow::Owned));
                }
                b'\\' => {
                    let out = decoded.get_or_insert_with(|| self.text[start..self.at].to_owned());
                    self.at += 1;
                    let escaped = self.peek()?;
                    self.at += 1;
                    out.push(match escaped {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let high = self.hex()?;
                            let scalar = if (0xd800..=0xdbff).contains(&high) {
                                if !self.text[self.at..].starts_with("\\u") {
                                    return None;
                                }
                                self.at += 2;
                                let low = self.hex()?;
                                if !(0xdc00..=0xdfff).contains(&low) {
                                    return None;
                                }
                                0x10000 + ((high - 0xd800) << 10) + low - 0xdc00
                            } else {
                                high
                            };
                            char::from_u32(scalar)?
                        }
                        _ => return None,
                    });
                }
                0..=0x1f => return None,
                _ => {
                    let character = self.text[self.at..].chars().next()?;
                    if let Some(out) = decoded.as_mut() {
                        out.push(character);
                    }
                    self.at += character.len_utf8();
                }
            }
        }
    }

    fn hex(&mut self) -> Option<u32> {
        let bytes = self.text.as_bytes().get(self.at..self.at + 4)?;
        let mut value = 0;
        for byte in bytes {
            value = value * 16 + char::from(*byte).to_digit(16)?;
        }
        self.at += 4;
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_are_typed_local_and_independent_of_order_or_spacing() {
        let value =
            Value::parse(r#"{"nested":{"id":8},"name" : "dev{rust","id":7,"ok":true}"#).unwrap();
        assert_eq!(value.get("id").and_then(Value::integer), Some(7));
        assert_eq!(value.get("name").and_then(Value::string), Some("dev{rust"));
        assert_eq!(value.get("ok").and_then(Value::boolean), Some(true));
        assert!(value.get("absent").is_none());
        assert!(value.get("name").and_then(Value::integer).is_none());
    }

    #[test]
    fn strings_decode_escapes_unicode_and_surrogate_pairs_without_moving_boundaries() {
        let value =
            Value::parse(r#"{"\u006eame":"a\"\\\/\b\f\n\r\t\u00f1\ud83d\ude80}["}"#).unwrap();
        assert_eq!(
            value.get("name").and_then(Value::string),
            Some("a\"\\/\u{8}\u{c}\n\r\tñ🚀}[")
        );
        assert!(
            Value::parse(r#"{"id":1,"\u0069d":2}"#)
                .unwrap()
                .get("id")
                .is_none()
        );
    }

    #[test]
    fn malformed_or_truncated_json_never_exposes_a_partial_value() {
        for text in [
            "",
            "[",
            "[1,]",
            r#"{"a":1,}"#,
            r#"{"a":}"#,
            r#"{"a" 1}"#,
            r#"{"a":"\q"}"#,
            r#"{"a":"\ud800"}"#,
            r#"{"a":"\udc00"}"#,
            r#"{"a":"\ud800\u0041"}"#,
            r#"{"a":"\u12"}"#,
            "{\"a\":\"\n\"}",
            "true false",
            "[01]",
            "[-]",
            "[1.]",
            "[1e]",
            "[+1]",
            "[NaN]",
            "[truex]",
        ] {
            assert!(Value::parse(text).is_none(), "{text:?}");
        }
        assert!(Value::parse(r#"[{"id":7}]"#).is_some());
    }

    #[test]
    fn numbers_are_validated_even_when_the_consumer_ignores_them() {
        let value = Value::parse("[0,-2,1.25,2e-3,4294967296,null,false]").unwrap();
        let values = value.array().unwrap();
        assert_eq!(values[0].unsigned(), Some(0));
        assert_eq!(values[1].integer(), Some(-2));
        assert!(values[2].integer().is_none());
        assert!(values[4].unsigned().is_none());
        assert_eq!(values[6].boolean(), Some(false));
    }

    #[test]
    fn input_depth_and_value_count_are_bounded() {
        assert!(Value::parse(&" ".repeat(super::super::MAX_REPLY_BYTES + 1)).is_none());
        assert!(
            Value::parse(&format!(
                "{}0{}",
                "[".repeat(MAX_DEPTH),
                "]".repeat(MAX_DEPTH)
            ))
            .is_some()
        );
        assert!(
            Value::parse(&format!(
                "{}0{}",
                "[".repeat(MAX_DEPTH + 1),
                "]".repeat(MAX_DEPTH + 1)
            ))
            .is_none()
        );
        assert!(Value::parse(&format!("[{}0]", "0,".repeat(MAX_VALUES))).is_none());
    }
}
