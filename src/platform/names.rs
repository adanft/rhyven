//! How the names of files compare: what a search finds in one, and which of two comes first.
//!
//! The two are different questions. A search is forgiving, so `musica` finds `Música`. An order is
//! the language's own, so `Ñandú` follows `nube` in Spanish and precedes it in English. Both answers
//! are worked out once per name and kept beside it, because a folder is searched on every keystroke
//! and sorted on every press of a column.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr;
use std::sync::OnceLock;

/// glibc's `LC_CTYPE_MASK | LC_COLLATE_MASK`: which letters there are, and what order they go in.
const LC_NAMES_MASK: c_int = (1 << 0) | (1 << 3);
/// GLib's `G_NORMALIZE_NFD`: every accent as a mark of its own after its letter.
const NORMALIZE_NFD: c_int = 0;

unsafe extern "C" {
    fn newlocale(category_mask: c_int, locale: *const c_char, base: *mut c_void) -> *mut c_void;
    /// Changes the locale of the calling thread alone, and returns the one it had.
    fn uselocale(locale: *mut c_void) -> *mut c_void;
}

#[link(name = "glib-2.0")]
unsafe extern "C" {
    fn g_utf8_normalize(text: *const c_char, length: isize, mode: c_int) -> *mut c_char;
    fn g_utf8_collate_key_for_filename(text: *const c_char, length: isize) -> *mut c_char;
    fn g_free(memory: *mut c_void);
}

/// `text` without case or accents, for finding one name inside another.
///
/// An accent can be stored inside its letter or after it, and the two look the same on screen while
/// sharing no bytes. Taking names apart first is what lets either find the other.
pub(crate) fn search_key(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    let decomposed = CString::new(text).ok().and_then(|text| {
        // SAFETY: `text` is valid UTF-8 and NUL-terminated, and the result is ours to free.
        unsafe { take_bytes(g_utf8_normalize(text.as_ptr(), -1, NORMALIZE_NFD)) }
    });
    let decomposed = decomposed.and_then(|bytes| String::from_utf8(bytes).ok());
    decomposed
        .as_deref()
        .unwrap_or(text)
        .chars()
        .flat_map(char::to_lowercase)
        .filter(|letter| !is_accent(*letter))
        .collect()
}

/// The combining diacritical marks. Not every mark in Unicode: in some scripts a mark is a vowel,
/// and leaving it out would leave out part of the word.
const fn is_accent(letter: char) -> bool {
    matches!(letter, '\u{300}'..='\u{36f}')
}

/// Bytes that order names the way the user's language does, numbers by value and the extension
/// apart, when compared as they are.
pub(crate) fn sort_key(name: &str) -> Vec<u8> {
    let plain = || name.as_bytes().to_vec();
    let (Ok(text), Some(locale)) = (CString::new(name), locale()) else {
        return plain();
    };
    // SAFETY: the locale lives as long as the process, the text is valid UTF-8, and this thread's
    // own locale is put back before anything else can run on it.
    unsafe {
        let previous = uselocale(locale);
        let key = g_utf8_collate_key_for_filename(text.as_ptr(), -1);
        uselocale(previous);
        take_bytes(key).unwrap_or_else(plain)
    }
}

/// Copies and frees a string GLib returned, or `None` for the null it returns on bad input.
///
/// # Safety
/// `text` must be null or a NUL-terminated string this caller owns and does not use again.
unsafe fn take_bytes(text: *mut c_char) -> Option<Vec<u8>> {
    if text.is_null() {
        return None;
    }
    // SAFETY: the caller hands over a live, owned string.
    unsafe {
        let bytes = CStr::from_ptr(text).to_bytes().to_vec();
        g_free(text.cast());
        Some(bytes)
    }
}

struct NameLocale(*mut c_void);

// SAFETY: a `locale_t` created once and never freed, only ever installed for reading.
unsafe impl Send for NameLocale {}
unsafe impl Sync for NameLocale {}

/// The user's language as the environment names it, without touching the process's own locale, for
/// the reason [`super::local_time`] gives. One that is not installed falls back to plain UTF-8.
fn locale() -> Option<*mut c_void> {
    static LOCALE: OnceLock<Option<NameLocale>> = OnceLock::new();
    LOCALE
        .get_or_init(|| named(c"").or_else(|| named(c"C.UTF-8")))
        .as_ref()
        .map(|locale| locale.0)
}

fn named(name: &CStr) -> Option<NameLocale> {
    // SAFETY: a null base asks for a fresh locale; the name is NUL-terminated.
    let locale = unsafe { newlocale(LC_NAMES_MASK, name.as_ptr(), ptr::null_mut()) };
    (!locale.is_null()).then_some(NameLocale(locale))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_forgives_case_and_accents_in_either_direction() {
        for (typed, name) in [
            ("musica", "Música"),
            ("MÚSICA", "musica.txt"),
            ("ano", "Año nuevo"),
            ("strasse", "Strasse"),
        ] {
            assert!(
                search_key(name).contains(&search_key(typed)),
                "{typed} finds {name}"
            );
        }
        assert!(!search_key("Música").contains(&search_key("musico")));
    }

    #[test]
    fn an_accent_stored_inside_its_letter_or_after_it_is_the_same_name() {
        let (inside, after) = ("M\u{fa}sica", "Mu\u{301}sica");
        assert_ne!(inside, after);
        assert_eq!(search_key(inside), search_key(after));
        assert_eq!(search_key(inside), "musica");
    }

    #[test]
    fn a_vowel_written_as_a_mark_is_not_an_accent() {
        assert_ne!(search_key("\u{915}\u{93f}"), search_key("\u{915}"));
    }

    #[test]
    fn numbers_order_by_value_and_extensions_apart_from_names() {
        let mut names = ["file10", "file9", "eventgenerator.c", "event.h", "event.c"];
        names.sort_by_key(|name| sort_key(name));
        assert_eq!(
            names,
            ["event.c", "event.h", "eventgenerator.c", "file9", "file10"]
        );
    }

    /// The order in each language this machine has. One it does not have proves nothing either way,
    /// so it is passed over; plain UTF-8 always exists and keeps the test from passing on nothing.
    #[test]
    fn each_language_orders_its_own_letters() {
        let ordered = |locale: &NameLocale| {
            let mut names = ["oso", "Ñandú", "nube", "Árbol", "arbol", "zorro"];
            // SAFETY: the test's locale outlives the scope and this thread's is restored after it.
            unsafe {
                let previous = uselocale(locale.0);
                names.sort_by_key(|name| {
                    let text = CString::new(*name).unwrap();
                    take_bytes(g_utf8_collate_key_for_filename(text.as_ptr(), -1)).unwrap()
                });
                uselocale(previous);
            }
            names
        };
        let spanish = [c"es_ES.UTF-8", c"es_BO.UTF-8", c"es_MX.UTF-8"];
        for locale in spanish.into_iter().filter_map(named) {
            assert_eq!(
                ordered(&locale),
                ["arbol", "Árbol", "nube", "Ñandú", "oso", "zorro"]
            );
        }
        if let Some(english) = named(c"en_US.UTF-8") {
            assert_eq!(
                ordered(&english),
                ["arbol", "Árbol", "Ñandú", "nube", "oso", "zorro"]
            );
        }
        let plain = named(c"C.UTF-8").expect("glibc always has it");
        assert_eq!(ordered(&plain)[0], "arbol");
    }

    #[test]
    fn asking_for_a_key_leaves_the_threads_own_locale_alone() {
        // SAFETY: a null argument only asks which locale is installed.
        unsafe {
            let before = uselocale(ptr::null_mut());
            sort_key("Árbol");
            assert_eq!(uselocale(ptr::null_mut()), before);
        }
    }
}
