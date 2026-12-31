//! How a path is written where only text can go: as a `file:` address, percent-escaped.
//!
//! Applications hand each other files this way, and the notes of the trash use the same escapes. A
//! name is bytes and not text, so both directions work on bytes.

use std::ffi::OsString;
use std::fmt::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// Left as they are, besides letters and digits: the same ones GLib leaves in a path.
const PLAIN: &[u8] = b"!$&'()*+,-./:=@_~";

pub(crate) fn from_path(path: &Path) -> String {
    let mut uri = String::from("file://");
    for byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || PLAIN.contains(byte) {
            uri.push(char::from(*byte));
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri
}

/// The path of a file on this computer; `None` for anything else, wherever it says it is.
pub(crate) fn to_path(uri: &[u8]) -> Option<PathBuf> {
    let (scheme, rest) = uri.split_at_checked(5)?;
    if !scheme.eq_ignore_ascii_case(b"file:") {
        return None;
    }
    // Two slashes start a computer's name, which for this one is empty or `localhost`.
    let path = match rest.strip_prefix(b"//") {
        Some(rest) => rest.strip_prefix(b"localhost").unwrap_or(rest),
        None => rest,
    };
    let path = unescape(path);
    let usable = path.as_bytes().starts_with(b"/") && !path.as_bytes().contains(&0);
    usable.then(|| PathBuf::from(path))
}

/// Undoes percent-escapes. What is not one is left alone.
pub(crate) fn unescape(escaped: &[u8]) -> OsString {
    let mut out = Vec::with_capacity(escaped.len());
    let mut at = 0;
    while at < escaped.len() {
        let byte = (escaped[at] == b'%')
            .then(|| escaped.get(at + 1..at + 3))
            .flatten()
            // A number may start with a sign, and an escape may not.
            .filter(|digits| digits.iter().all(u8::is_ascii_hexdigit))
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        out.push(byte.unwrap_or(escaped[at]));
        at += if byte.is_some() { 3 } else { 1 };
    }
    OsString::from_vec(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_name_a_disk_can_hold_comes_back_as_it_was() {
        for name in [
            &b"/home/me/plain.txt"[..],
            "/año 100%/ñandú #1?.txt".as_bytes(),
            b"/two\nlines\r",
            b"/not \xff utf-8",
        ] {
            let path = PathBuf::from(OsString::from_vec(name.to_vec()));
            let uri = from_path(&path);
            assert!(uri.bytes().all(|byte| byte.is_ascii_graphic()), "{uri}");
            assert_eq!(to_path(uri.as_bytes()), Some(path));
        }
        let spaced = from_path(Path::new("/a b/ñ;%"));
        assert_eq!(spaced, "file:///a%20b/%C3%B1%3B%25");
    }

    #[test]
    fn only_files_on_this_computer_have_a_path() {
        let at = |uri: &str| to_path(uri.as_bytes());
        assert_eq!(at("file:///a"), Some("/a".into()));
        assert_eq!(at("FILE://localhost/a"), Some("/a".into()));
        assert_eq!(at("file:/a"), Some("/a".into()));
        for elsewhere in [
            "file://server/a",
            "file://localhosts/a",
            "sftp://server/a",
            "trash:///a",
            "https://example.org/a",
            "/a",
            "file:a",
            "file:///a%00b",
            "",
        ] {
            assert_eq!(at(elsewhere), None, "{elsewhere}");
        }
    }

    #[test]
    fn escapes_that_are_not_escapes_are_left_alone() {
        assert_eq!(unescape(b"a%2Fb%zz%4"), "a/b%zz%4");
    }

    #[test]
    fn a_sign_is_no_part_of_an_escape() {
        assert_eq!(unescape(b"%+5%-5%5"), "%+5%-5%5");
    }
}
