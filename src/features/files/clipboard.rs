//! Files on the clipboard: this window's for every other application, and theirs for this one.
//!
//! There is no standard for it, only what file managers have come to share. Files are a
//! `text/uri-list`, which says nothing of whether they were copied or cut. Nautilus, Nemo, Thunar and
//! PCManFM say it in a format of their own that also carries the list; KDE's say it in a separate one.
//! All of them are offered here, and all of them are understood.
//!
//! Nothing here touches the clipboard. It says what to ask of it, and takes what comes back.

use crate::platform::file_ops::Request;
use crate::platform::uri;
use crate::runtime::overlay::{ClipboardContent, OverlayClipboardIntent};
use std::collections::{HashSet, VecDeque};
use std::ffi::CStr;
use std::path::{Path, PathBuf};

/// `copy` or `cut`, then one address to a line.
const GNOME: &CStr = c"x-special/gnome-copied-files";
/// One address to a line, with `#` before a comment.
pub(super) const URI_LIST: &CStr = c"text/uri-list";
/// `1` for a list that was cut.
const KDE_CUT: &CStr = c"application/x-kde-cutselection";

/// What this window copied, while it is still what the clipboard holds. Pasting it here needs no
/// round trip through the compositor. The files are named, not held: whatever they are when pasted is
/// what goes.
struct Held {
    paths: Vec<PathBuf>,
    /// The same again for what was cut, asked about for every entry in every frame.
    cut: Option<HashSet<PathBuf>>,
}

/// How another application's files can be had.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Offered {
    Gnome,
    UriList { tells_cut: bool },
}

/// A paste waiting for another application to hand over what it has.
struct Incoming {
    into: PathBuf,
    asked: &'static CStr,
    cut: bool,
}

/// What a paste came to.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Pasted {
    /// More was asked for, or there was nothing.
    Nothing,
    Files(Request),
    /// Files were offered and none is on this computer.
    Elsewhere,
}

#[derive(Default)]
pub(super) struct Clipboard {
    held: Option<Held>,
    offered: Option<Offered>,
    incoming: Option<Incoming>,
    intents: VecDeque<OverlayClipboardIntent>,
}

impl Clipboard {
    pub(super) fn take(&mut self, paths: Vec<PathBuf>, cut: bool) {
        if paths.is_empty() {
            return;
        }
        self.incoming = None;
        self.ask(OverlayClipboardIntent::Offer(content(&paths, cut)));
        let cut = cut.then(|| paths.iter().cloned().collect());
        self.held = Some(Held { paths, cut });
    }

    /// Has these dragged from the press being held. The clipboard keeps what it had.
    pub(super) fn drag(&mut self, paths: &[PathBuf]) {
        self.ask(OverlayClipboardIntent::Drag(dragged(paths)));
    }

    pub(super) fn can_paste(&self) -> bool {
        self.held.is_some() || self.offered.is_some()
    }

    /// Whether this is waiting to be moved, which is drawn on it.
    pub(super) fn is_cut(&self, path: &Path) -> bool {
        let cut = self.held.as_ref().and_then(|held| held.cut.as_ref());
        cut.is_some_and(|cut| cut.contains(path))
    }

    pub(super) fn paste(&mut self, into: PathBuf) -> Pasted {
        if let Some(held) = &self.held {
            let (paths, cut) = (held.paths.clone(), held.cut.is_some());
            return self.pasted(paths, cut, into);
        }
        let Some(offered) = self.offered else {
            return Pasted::Nothing;
        };
        let asked = match offered {
            Offered::Gnome => GNOME,
            // Whether it was cut comes first: it decides what is done with the list.
            Offered::UriList { tells_cut: true } => KDE_CUT,
            Offered::UriList { tells_cut: false } => URI_LIST,
        };
        self.fetch(asked, false, into);
        Pasted::Nothing
    }

    /// Takes what the other application handed over; nothing if it could not.
    pub(super) fn fetched(&mut self, bytes: Option<&[u8]>) -> Pasted {
        let Some(Incoming { into, asked, cut }) = self.incoming.take() else {
            return Pasted::Nothing;
        };
        let Some(bytes) = bytes else {
            return Pasted::Nothing;
        };
        if asked == KDE_CUT {
            self.fetch(URI_LIST, bytes.starts_with(b"1"), into);
            return Pasted::Nothing;
        }
        let (cut, list) = if asked == GNOME {
            let (word, list) = split_line(bytes);
            match word {
                b"cut" => (true, list),
                b"copy" => (false, list),
                _ => return Pasted::Nothing,
            }
        } else {
            (cut, bytes)
        };
        let Some(paths) = listed(list) else {
            return Pasted::Nothing;
        };
        if paths.is_empty() {
            return Pasted::Elsewhere;
        }
        self.pasted(paths, cut, into)
    }

    /// What the clipboard holds changed: `ours` is whether it is still what was taken here.
    pub(super) fn changed(&mut self, ours: bool, holds: &dyn Fn(&CStr) -> bool) {
        if !ours {
            self.held = None;
        }
        self.offered = if holds(GNOME) {
            Some(Offered::Gnome)
        } else {
            holds(URI_LIST).then(|| Offered::UriList {
                tells_cut: holds(KDE_CUT),
            })
        };
    }

    pub(super) fn next_intent(&mut self) -> Option<OverlayClipboardIntent> {
        self.intents.pop_front()
    }

    fn ask(&mut self, intent: OverlayClipboardIntent) {
        self.intents.push_back(intent);
    }

    fn fetch(&mut self, asked: &'static CStr, cut: bool, into: PathBuf) {
        self.incoming = Some(Incoming { into, asked, cut });
        self.ask(OverlayClipboardIntent::Fetch(asked));
    }

    fn pasted(&mut self, sources: Vec<PathBuf>, cut: bool, into: PathBuf) -> Pasted {
        Pasted::Files(if cut {
            // Pasted once: afterwards it is not where it was, for this window or any other.
            self.held = None;
            self.offered = None;
            self.ask(OverlayClipboardIntent::Clear);
            Request::Move { sources, into }
        } else {
            Request::Copy { sources, into }
        })
    }
}

/// The files in every form an application may ask for them, plain text for a terminal included.
fn content(paths: &[PathBuf], cut: bool) -> ClipboardContent {
    let addresses: Vec<String> = paths.iter().map(|path| uri::from_path(path)).collect();
    let word = if cut { "cut" } else { "copy" };
    let gnome = format!("{word}\n{}", addresses.join("\n"));
    let content = ClipboardContent::default().with(GNOME, gnome.into_bytes());
    let content = if cut {
        content.with(KDE_CUT, *b"1")
    } else {
        content
    };
    listing(content, paths, &addresses)
}

/// The files as something dragged, where moving or copying is told by the drag itself.
pub(super) fn dragged(paths: &[PathBuf]) -> ClipboardContent {
    let addresses: Vec<String> = paths.iter().map(|path| uri::from_path(path)).collect();
    listing(ClipboardContent::default(), paths, &addresses)
}

fn listing(content: ClipboardContent, paths: &[PathBuf], addresses: &[String]) -> ClipboardContent {
    let list: String = addresses
        .iter()
        .flat_map(|address| [address.as_str(), "\r\n"])
        .collect();
    let names: Vec<_> = paths.iter().map(|path| path.to_string_lossy()).collect();
    content
        .with(URI_LIST, list.into_bytes())
        .with_text(names.join("\n").into_bytes())
}

/// The files on this computer in a `text/uri-list`; none at all if it names nothing.
pub(super) fn listed(bytes: &[u8]) -> Option<Vec<PathBuf>> {
    let mut addresses = addresses(bytes).peekable();
    addresses.peek()?;
    Some(addresses.filter_map(uri::to_path).collect())
}

fn split_line(bytes: &[u8]) -> (&[u8], &[u8]) {
    let end = bytes.iter().position(|byte| *byte == b'\n');
    let (line, rest) = bytes.split_at(end.unwrap_or(bytes.len()));
    (line.trim_ascii_end(), rest.get(1..).unwrap_or_default())
}

fn addresses(list: &[u8]) -> impl Iterator<Item = &[u8]> {
    list.split(|byte| *byte == b'\n')
        .map(<[u8]>::trim_ascii)
        .filter(|line| !line.is_empty() && !line.starts_with(b"#"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copy(sources: &[&str], into: &str) -> Pasted {
        Pasted::Files(Request::Copy {
            sources: sources.iter().map(PathBuf::from).collect(),
            into: into.into(),
        })
    }

    fn moved(sources: &[&str], into: &str) -> Pasted {
        Pasted::Files(Request::Move {
            sources: sources.iter().map(PathBuf::from).collect(),
            into: into.into(),
        })
    }

    /// Hands one window's clipboard to another through the formats in `known`, as two applications
    /// that only share those would.
    fn hand_over(from: &mut Clipboard, to: &mut Clipboard, known: &[&CStr]) -> Pasted {
        let Some(OverlayClipboardIntent::Offer(content)) = from.next_intent() else {
            panic!("nothing was offered");
        };
        let holds = |format: &CStr| known.contains(&format) && content.get(format).is_some();
        to.changed(false, &holds);
        assert!(to.can_paste());
        let mut pasted = to.paste("/into".into());
        while let Some(OverlayClipboardIntent::Fetch(format)) = to
            .intents
            .pop_front_if(|intent| matches!(intent, OverlayClipboardIntent::Fetch(_)))
        {
            assert_eq!(pasted, Pasted::Nothing);
            pasted = to.fetched(content.get(format).map(|bytes| &bytes[..]));
        }
        pasted
    }

    #[test]
    fn what_one_window_takes_another_can_paste_by_either_convention() {
        let files = ["/a/año 100%.txt", "/a/two\nlines"];
        let paths = || files.iter().map(PathBuf::from).collect::<Vec<_>>();
        for known in [
            &[GNOME][..],
            &[URI_LIST, KDE_CUT],
            &[GNOME, URI_LIST, KDE_CUT],
        ] {
            for cut in [false, true] {
                let (mut from, mut to) = (Clipboard::default(), Clipboard::default());
                from.take(paths(), cut);
                let pasted = hand_over(&mut from, &mut to, known);
                let cleared = matches!(to.next_intent(), Some(OverlayClipboardIntent::Clear));
                assert_eq!(cleared, cut, "only what was cut is gone from the clipboard");
                if cut {
                    assert_eq!(pasted, moved(&files, "/into"));
                    assert!(!to.can_paste());
                } else {
                    assert_eq!(pasted, copy(&files, "/into"));
                    assert!(to.can_paste());
                }
            }
        }
    }

    #[test]
    fn a_list_that_does_not_say_it_was_cut_is_copied() {
        let (mut from, mut to) = (Clipboard::default(), Clipboard::default());
        from.take(vec!["/a".into()], true);
        assert_eq!(
            hand_over(&mut from, &mut to, &[URI_LIST]),
            copy(&["/a"], "/into")
        );
    }

    #[test]
    fn its_forms_are_the_ones_others_read() {
        let content = content(&["/a b".into(), "/c".into()], true);
        let form = |format| String::from_utf8(content.get(format).unwrap().to_vec()).unwrap();
        assert_eq!(form(GNOME), "cut\nfile:///a%20b\nfile:///c");
        assert_eq!(form(URI_LIST), "file:///a%20b\r\nfile:///c\r\n");
        assert_eq!(form(KDE_CUT), "1");
        assert_eq!(form(c"text/plain"), "/a b\n/c");
    }

    #[test]
    fn what_is_not_a_list_of_files_here_is_never_acted_on() {
        let paste = |format: &'static CStr, bytes: Option<&[u8]>| {
            let mut clipboard = Clipboard::default();
            clipboard.changed(false, &|asked| asked == format);
            clipboard.paste("/into".into());
            clipboard.fetched(bytes)
        };
        assert_eq!(paste(GNOME, None), Pasted::Nothing);
        assert_eq!(paste(GNOME, Some(b"")), Pasted::Nothing);
        assert_eq!(paste(GNOME, Some(b"cut")), Pasted::Nothing);
        assert_eq!(paste(GNOME, Some(b"burn\nfile:///a")), Pasted::Nothing);
        assert_eq!(paste(URI_LIST, Some(b"# nothing\r\n")), Pasted::Nothing);
        let far = b"cut\nsftp://server/a\nfile://server/b\n";
        assert_eq!(paste(GNOME, Some(far)), Pasted::Elsewhere);
        let mixed = b"# a comment\r\nhttps://a.org/\r\nfile:///a\r\n\r\n";
        assert_eq!(paste(URI_LIST, Some(mixed)), copy(&["/a"], "/into"));

        let mut unasked = Clipboard::default();
        assert_eq!(unasked.fetched(Some(b"copy\nfile:///a")), Pasted::Nothing);
    }

    #[test]
    fn what_was_taken_here_is_let_go_when_something_else_is_copied() {
        let mut clipboard = Clipboard::default();
        clipboard.take(vec!["/a".into()], true);
        clipboard.changed(true, &|_| true);
        assert!(clipboard.is_cut(Path::new("/a")));
        clipboard.changed(false, &|_| false);
        assert!(!clipboard.is_cut(Path::new("/a")) && !clipboard.can_paste());
        assert_eq!(clipboard.paste("/into".into()), Pasted::Nothing);
    }
}
