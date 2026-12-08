//! Publishing the chosen theme to the compositor.
//!
//! Rhyven draws its own surfaces, but a desktop is more than one program: window borders belong
//! to Hyprland, and a theme that stopped at Rhyven's own panels would leave half the screen on
//! yesterday's colours.
//!
//! What is written is a Lua module, because that is what a Hyprland config can read. Its Lua API
//! has no `source` and `get_config` answers Hyprland's own options rather than a file's
//! variables, so a config wanting these colours from a hyprlang file had to open it and match
//! every line out of it by hand. A table `require` returns is one line instead.
//!
//! The file written here is Rhyven's alone. It carries a header saying so, it lives at a path
//! nothing else owns by convention, and it is rewritten whole on every change rather than edited
//! — a managed file with no user content in it has nothing to preserve, and merging into one
//! would be inventing a problem. Anything the user wants to keep goes in their own config, which
//! `require`s this one.
//!
//! Failure is silent and feature-local. A machine without Hyprland, a read-only config directory,
//! a compositor that is not listening — none of those are reasons to refuse to change the theme
//! Rhyven itself draws with.

use super::hyprland_ipc::{self, SocketPaths};
use super::secure_dir::{
    DirectoryAccess, atomic_replace_private, open_or_create_directory, open_root_path,
};
use crate::shared::ui::Color;
use crate::theme::CatalogueTheme;
use std::env;
use std::os::fd::{AsRawFd, OwnedFd};

const CONFIG_HOME_FALLBACK: &str = ".config";
const HYPR_DIRECTORY: &str = "hypr";
/// Named for the shell rather than for what it holds, so `require("rhyven")` reads it.
const THEME_FILE: &str = "rhyven.lua";

/// Renders the compositor's Lua module for one palette.
///
/// Three roles, because these are the colours a compositor config sets: the tone an active
/// border takes, the tone an inactive one takes, and the floor behind everything. Rhyven paints
/// its own panels and its own lock screen, so the rest of the palette has no reader out here —
/// and a generated file carrying eight values nobody names is eight values that go stale
/// unnoticed.
///
/// Named for the job rather than the shade, exactly as the palette is: a config reading
/// `theme.primary` keeps meaning the same thing when the theme changes under it.
fn lua_module(theme: &CatalogueTheme) -> String {
    let palette = theme.palette();
    let mut out = String::new();
    out.push_str("-- Written by rhyven. Edits are lost on the next theme change.\n");
    out.push_str("-- require(\"rhyven\") from hyprland.lua.\n");
    out.push_str(&format!(
        "-- theme = {}\n\nreturn {{\n",
        comment_safe(theme.key())
    ));

    for (name, color) in [
        ("primary", palette.primary),
        ("outline", palette.border),
        // The floor, not the surface a rung above it: a compositor's background is what windows
        // are absent from, which is the same thing this shell paints under its own panels.
        ("shadow", palette.background),
    ] {
        out.push_str(&format!("\t{name} = \"rgb({})\",\n", hex(color)));
    }

    out.push_str("}\n");
    out
}

fn comment_safe(value: &str) -> String {
    value
        .chars()
        .filter(|character| !character.is_control())
        .collect()
}

fn hex(color: Color) -> String {
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!(
        "{:02x}{:02x}{:02x}",
        channel(color.red),
        channel(color.green),
        channel(color.blue)
    )
}

/// Writes the module and asks the compositor to re-read its config.
///
/// Reports whether the file was written. The reload is best-effort and its outcome is not part of
/// that answer: a compositor that is not running is an ordinary state for a shell that can also
/// be started before it, and the file is still correct for the next time it starts.
pub(crate) fn publish(theme: &CatalogueTheme) -> bool {
    let Some(directory) = open_hypr_directory() else {
        return false;
    };
    if write_file(&directory, &lua_module(theme)).is_none() {
        return false;
    }
    request_reload();
    true
}

fn write_file(directory: &OwnedFd, contents: &str) -> Option<()> {
    atomic_replace_private(directory.as_raw_fd(), THEME_FILE, contents.as_bytes()).ok()
}

/// Asks Hyprland to re-read its configuration directly over its request socket.
///
/// Best-effort: the file is already correct, and a compositor that is not running (or a test build
/// where `socket_paths()` resolves nothing) simply leaves the file ready for the next start.
fn request_reload() {
    if let Some(paths) = hyprland_ipc::socket_paths() {
        let _ = reload_at(&paths);
    }
}

fn reload_at(paths: &SocketPaths) -> bool {
    hyprland_ipc::request(paths, "reload").is_some()
}

/// Opens the compositor's config directory, creating it when it is not there.
///
/// A test build opens nothing, for the reason `preferences` resolves no config root there: its
/// binary runs inside the developer's own session, and the directory the environment names is
/// the one their compositor reads its theme from. Publishing from a test would rewrite that and
/// reload their session.
fn open_hypr_directory() -> Option<OwnedFd> {
    if cfg!(test) {
        return None;
    }
    let config_home = env::var("XDG_CONFIG_HOME").ok().filter(|p| !p.is_empty());
    let config = match config_home {
        Some(path) => open_root_path("XDG_CONFIG_HOME", &path, DirectoryAccess::Owned).ok()?,
        None => {
            let home = env::var("HOME").ok().filter(|p| !p.is_empty())?;
            let home = open_root_path("HOME", &home, DirectoryAccess::Owned).ok()?;
            open_or_create_directory(
                home.as_raw_fd(),
                CONFIG_HOME_FALLBACK,
                DirectoryAccess::Owned,
            )
            .ok()?
        }
    };
    // The compositor's own directory, which it already owns and which is not private — it reads
    // its config back out of this one.
    open_or_create_directory(config.as_raw_fd(), HYPR_DIRECTORY, DirectoryAccess::Owned).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeId;

    /// One built-in as the catalogue entry the publisher now takes.
    fn entry(id: ThemeId) -> CatalogueTheme {
        CatalogueTheme::new(id.key().to_owned(), id.label().to_owned(), id.palette())
    }

    #[test]
    fn the_module_returns_a_table_hyprland_can_require() {
        let rendered = lua_module(&entry(ThemeId::CatppuccinMocha));

        // A module is what `require` wants: one expression returning a table. Anything else
        // returns nil, and the config reading it fails on the field access rather than on the
        // require, which is a much harder error to place.
        assert!(rendered.contains("return {"));
        assert!(rendered.trim_end().ends_with('}'));
        assert!(rendered.contains(r#"primary = "rgb(cba6f7)","#));
        assert!(rendered.contains(r#"outline = "rgb(45475a)","#));
        // The floor rather than the surface a rung above it, which is 1e1e2e.
        assert!(rendered.contains(r#"shadow = "rgb(11111b)","#));
    }

    #[test]
    fn the_module_carries_only_the_roles_a_compositor_config_sets() {
        let rendered = lua_module(&entry(ThemeId::CatppuccinMocha));

        // Rhyven paints its own panels and its own lock screen, so nothing out here reads the
        // rest of the palette. Writing it anyway would be values going stale unnoticed in a file
        // nobody edits.
        for absent in [
            "secondary",
            "accent",
            "warning",
            "surface",
            "on_surface",
            "Veil",
        ] {
            assert!(
                !rendered.contains(absent),
                "the module should not carry {absent}"
            );
        }
    }

    #[test]
    fn the_module_says_who_wrote_it_and_which_theme_it_is() {
        let rendered = lua_module(&entry(ThemeId::KanagawaWave));

        // A managed file that did not announce itself would look hand-written to whoever opens
        // it next, and their edits would vanish without explanation.
        assert!(rendered.starts_with("-- Written by rhyven."));
        assert!(rendered.contains("-- theme = kanagawa-wave"));
        // And it says how to read it, so finding the file is enough to use it.
        assert!(rendered.contains(r#"require("rhyven")"#));
    }

    #[test]
    fn every_theme_renders_all_three_roles() {
        // A missing field is not a wrong colour: it is `nil` reaching `hl.config`, and the
        // failure lands on the whole desktop rather than on one border.
        for theme in ThemeId::ALL {
            let rendered = lua_module(&entry(theme));
            for name in ["primary", "outline", "shadow"] {
                assert!(
                    rendered.contains(&format!("\t{name} = \"rgb(")),
                    "{} is missing {name}",
                    theme.key()
                );
            }
        }
    }

    #[test]
    fn every_value_is_a_quoted_lua_string() {
        // An unquoted `rgb(...)` parses as a call to a function the config has never defined, and
        // the error names the config rather than this file.
        for theme in ThemeId::ALL {
            for line in lua_module(&entry(theme))
                .lines()
                .filter(|line| line.starts_with('\t'))
            {
                assert!(
                    line.ends_with("\","),
                    "{} renders a bare value: {line}",
                    theme.key()
                );
            }
        }
    }

    #[test]
    fn a_colour_renders_as_six_hex_digits() {
        assert_eq!(hex(Color::srgb8(0x00, 0x00, 0x00)), "000000");
        assert_eq!(hex(Color::srgb8(0xff, 0xff, 0xff)), "ffffff");
        assert_eq!(hex(Color::srgb8(0xcb, 0xa6, 0xf7)), "cba6f7");
    }

    #[test]
    fn two_themes_never_render_the_same_file() {
        // Otherwise publishing would be a no-op the user could see was wrong.
        let mocha = lua_module(&entry(ThemeId::CatppuccinMocha));
        let latte = lua_module(&entry(ThemeId::CatppuccinLatte));

        assert_ne!(mocha, latte);
    }

    #[test]
    fn an_unvalidated_theme_key_cannot_break_out_of_the_lua_comment() {
        let hostile = CatalogueTheme::new(
            "dark\nos.execute('id')\r--".to_owned(),
            "Hostile".to_owned(),
            ThemeId::CatppuccinMocha.palette(),
        );
        let rendered = lua_module(&hostile);

        let lines: Vec<&str> = rendered.lines().collect();
        assert_eq!(
            lines[0],
            "-- Written by rhyven. Edits are lost on the next theme change."
        );
        assert_eq!(lines[1], "-- require(\"rhyven\") from hyprland.lua.");
        assert!(lines[2].starts_with("-- theme = "));
        assert_eq!(lines[3], "");
        assert_eq!(lines[4], "return {");
        assert!(
            !rendered
                .lines()
                .skip(3)
                .any(|line| line.contains("os.execute"))
        );
    }

    #[test]
    fn reload_sends_reload_directly_to_hyprland_request_socket() {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixListener;

        let dir = std::env::temp_dir().join(format!(
            "rhyven-theme-reload-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let request = dir.join(".socket.sock");
        let listener = UnixListener::bind(&request).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0_u8; 32];
            let read = stream.read(&mut buf).unwrap();
            assert_eq!(&buf[..read], b"reload");
            stream.write_all(b"ok").unwrap();
        });
        let paths = SocketPaths {
            request,
            event: dir.join(".socket2.sock"),
        };

        assert!(reload_at(&paths));
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
