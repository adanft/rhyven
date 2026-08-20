//! Publishing the chosen theme to the compositor.
//!
//! Wayface draws its own surfaces, but a desktop is more than one program: window borders and the
//! lock screen belong to Hyprland, and a theme that stopped at Wayface's own panels would leave
//! half the screen on yesterday's colours.
//!
//! The file written here is Wayface's alone. It carries a header saying so, it lives at a path
//! nothing else owns by convention, and it is rewritten whole on every change rather than edited
//! — a managed file with no user content in it has nothing to preserve, and merging into one
//! would be inventing a problem. Anything the user wants to keep goes in their own config, which
//! `source`s this one.
//!
//! Failure is silent and feature-local. A machine without Hyprland, a read-only config directory,
//! a compositor that is not listening — none of those are reasons to refuse to change the theme
//! Wayface itself draws with.

use super::secure_dir::{
    DirectoryAccess, create_private_file, open_or_create_directory, open_root_path, rename_child,
};
use crate::shared::ui::Color;
use crate::theme::CatalogueTheme;
use std::env;
use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::process::{Command, Stdio};

const CONFIG_HOME_FALLBACK: &str = ".config";
const HYPR_DIRECTORY: &str = "hypr";
const THEME_FILE: &str = "wayface-theme.conf";
const THEME_TEMPORARY: &str = "wayface-theme.conf.new";

/// Renders the compositor's variable file for one palette.
///
/// Hyprland's own syntax: `$name = rgb(rrggbb)`. Each variable is named for the job it does
/// rather than the shade it is, exactly as the palette is — so a config that reads `$primary`
/// keeps meaning the same thing when the theme changes under it.
pub(crate) fn hyprland_variables(theme: &CatalogueTheme) -> String {
    let palette = theme.palette();
    let mut out = String::new();
    out.push_str("# Written by wayface. Edits are lost on the next theme change.\n");
    out.push_str("# Source this from hyprland.conf; hyprlock can source it too.\n");
    out.push_str(&format!("# theme = {}\n\n", theme.key()));

    for (name, color) in [
        ("primary", palette.primary),
        ("secondary", palette.secondary),
        ("accent", palette.info),
        ("warning", palette.warning),
        ("error", palette.danger),
        ("outline", palette.border),
        // `$shadow` is the floor and `$surface` the rung above it, the same order the shell
        // paints in. Exported from the surface roles rather than from `on_accent`, which only
        // happens to equal the floor in the dark palettes and is a text colour everywhere.
        ("shadow", palette.background),
        ("surface", palette.surface),
        ("surfaceRaised", palette.surface_raised),
        ("on_surface", palette.text),
        ("on_surfaceMuted", palette.text_muted),
    ] {
        out.push_str(&format!("${name} = rgb({})\n", hex(color)));
        // The bare form too: Hyprland's `rgb()` is not accepted everywhere a colour is, and a
        // config that needs the plain digits should not have to strip the wrapper itself.
        out.push_str(&format!("${name}Hex = {}\n", hex(color)));
    }

    // A translucent ground, which is what a blurred panel or a lock screen overlay wants. Written
    // out rather than left to the config, because composing an alpha onto a variable is exactly
    // the kind of string surgery Hyprland's syntax makes awkward.
    // Half-transparent `$surface`, not `$shadow`: a veil is laid over something rather than under
    // it, so it takes the tone a panel is made of, not the floor a panel sits on.
    out.push_str(&format!(
        "\n$surfaceVeil = rgba({}80)\n",
        hex(palette.surface)
    ));
    out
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

/// Writes the variable file and asks the compositor to re-read its config.
///
/// Reports whether the file was written. The reload is best-effort and its outcome is not part of
/// that answer: a compositor that is not running is an ordinary state for a shell that can also
/// be started before it, and the file is still correct for the next time it starts.
pub(crate) fn publish(theme: &CatalogueTheme) -> bool {
    let Some(directory) = open_hypr_directory() else {
        return false;
    };
    if write_file(&directory, &hyprland_variables(theme)).is_none() {
        return false;
    }
    request_reload();
    true
}

fn write_file(directory: &OwnedFd, contents: &str) -> Option<()> {
    let file = create_private_file(directory.as_raw_fd(), THEME_TEMPORARY).ok()?;
    // SAFETY: the descriptor is owned here and given up exactly once to the writer.
    let mut writer = unsafe { std::fs::File::from_raw_fd(file.into_raw_fd()) };
    writer.write_all(contents.as_bytes()).ok()?;
    writer.flush().ok()?;
    // Renamed over the real name, so a compositor reading mid-write sees the old file whole
    // rather than a truncated one — which in Hyprland's syntax would be a parse error on screen.
    rename_child(directory.as_raw_fd(), THEME_TEMPORARY, THEME_FILE).ok()?;
    Some(())
}

/// Asks Hyprland to re-read its configuration.
///
/// Detached and unwaited. The reload is a courtesy — the file is already correct — and blocking
/// the caller on a compositor that may not be running would make choosing a theme feel stuck.
fn request_reload() {
    let _ = Command::new("hyprctl")
        .arg("reload")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

/// Opens the compositor's config directory, creating it when it is not there.
fn open_hypr_directory() -> Option<OwnedFd> {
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
    fn every_variable_is_written_in_the_compositors_own_syntax() {
        let rendered = hyprland_variables(&entry(ThemeId::CatppuccinMocha));

        assert!(rendered.contains("$primary = rgb(cba6f7)"));
        assert!(rendered.contains("$surface = rgb(1e1e2e)"));
        assert!(rendered.contains("$on_surface = rgb(cdd6f4)"));
        // The bare form as well, for the places `rgb()` is not accepted.
        assert!(rendered.contains("$primaryHex = cba6f7"));
        // And a translucent ground for anything blurred behind a panel.
        assert!(rendered.contains("$surfaceVeil = rgba(1e1e2e80)"));
    }

    #[test]
    fn the_file_says_who_wrote_it_and_which_theme_it_is() {
        let rendered = hyprland_variables(&entry(ThemeId::KanagawaWave));

        // A managed file that did not announce itself would look hand-written to whoever opens
        // it next, and their edits would vanish without explanation.
        assert!(rendered.starts_with("# Written by wayface."));
        assert!(rendered.contains("# theme = kanagawa-wave"));
    }

    #[test]
    fn every_theme_renders_without_a_gap() {
        // A missing variable is worse than a wrong colour: the compositor fails to parse a
        // config that references it, and the failure lands on the whole desktop.
        for theme in ThemeId::ALL {
            let rendered = hyprland_variables(&entry(theme));
            for name in [
                "primary",
                "secondary",
                "accent",
                "warning",
                "error",
                "outline",
                "surface",
                "surfaceRaised",
                "shadow",
                "on_surface",
                "on_surfaceMuted",
            ] {
                assert!(
                    rendered.contains(&format!("${name} = rgb(")),
                    "{} is missing ${name}",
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
        let mocha = hyprland_variables(&entry(ThemeId::CatppuccinMocha));
        let latte = hyprland_variables(&entry(ThemeId::CatppuccinLatte));

        assert_ne!(mocha, latte);
    }

    #[test]
    fn the_temporary_name_is_never_the_real_one() {
        assert_ne!(THEME_FILE, THEME_TEMPORARY);
    }
}
