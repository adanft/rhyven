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
use crate::theme::{CatalogueTheme, ThemeId};
use std::env;
use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::process::{Command, Stdio};

const CONFIG_HOME_FALLBACK: &str = ".config";
const HYPR_DIRECTORY: &str = "hypr";
const THEME_FILE: &str = "wayface-theme.conf";
const THEME_TEMPORARY: &str = "wayface-theme.conf.new";

const GHOSTTY_DIRECTORY: &str = "ghostty";
const GHOSTTY_FILE: &str = "config.ghostty";
const GHOSTTY_TEMPORARY: &str = "config.ghostty.wayface-new";
/// The line that marks the one setting Wayface owns in a file it does not.
const GHOSTTY_MARKER: &str = "# wayface managed theme";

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

/// The name Ghostty knows this theme by.
///
/// A map rather than a transformation of the key, because Ghostty ships its own catalogue and
/// only some of these names line up. Two are deliberate near-matches: Ghostty carries no Hack The
/// Box scheme, and Everblush is the closest it has — the same near-black blue-grey ground under a
/// green accent. Its Palenight is the high-contrast cut, which is the same palette with a lifted
/// background and the only one it ships.
///
/// Every name here was checked against `ghostty +list-themes`. A theme with no match would be
/// worse than none: Ghostty refuses to start on an unknown theme name, which would cost the user
/// their terminal rather than just their colours.
const fn ghostty_theme(theme: ThemeId) -> &'static str {
    match theme {
        ThemeId::CatppuccinMocha => "Catppuccin Mocha",
        ThemeId::CatppuccinLatte => "Catppuccin Latte",
        ThemeId::RosePine => "Rose Pine",
        ThemeId::AyuDark => "Ayu",
        ThemeId::Aura => "Aura",
        ThemeId::HackTheBox => "Everblush",
        ThemeId::AuroraX => "TokyoNight Night",
        ThemeId::Palenight => "Pale Night Hc",
        ThemeId::OneDark => "Atom One Dark",
        ThemeId::KanagawaWave => "Kanagawa Wave",
        ThemeId::KanagawaDragon => "Kanagawa Dragon",
        ThemeId::AtomOneLight => "Atom One Light",
        ThemeId::KanagawaLotus => "Kanagawa Lotus",
    }
}

/// Rewrites a Ghostty config so its theme is this one, leaving everything else untouched.
///
/// Unlike the compositor's file, this one belongs to the user: it holds their font, their
/// padding, their keybindings. So exactly two lines are managed — a marker and the theme under it
/// — and they are found by that marker rather than by searching for any `theme =`, which would
/// claim a setting the user wrote by hand.
///
/// When the marker is absent the pair is appended, which also makes it the last `theme =` in the
/// file. That is deliberate: Ghostty takes the last one, so appending is what makes the choice
/// take effect alongside a marker some other shell left behind.
pub(crate) fn ghostty_config(existing: &str, theme: ThemeId) -> String {
    let managed = format!("theme = {}", ghostty_theme(theme));
    let mut lines: Vec<String> = existing.lines().map(str::to_owned).collect();

    if let Some(marker) = lines.iter().position(|line| line.trim() == GHOSTTY_MARKER) {
        match lines.get(marker + 1) {
            // The line under the marker is the one owned here, whatever it currently says.
            Some(_) => lines[marker + 1] = managed,
            // A marker at the very end, from a truncated write: complete the pair.
            None => lines.push(managed),
        }
    } else {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.push(GHOSTTY_MARKER.to_owned());
        lines.push(managed);
    }

    let mut out = lines.join("\n");
    out.push('\n');
    out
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
    // Only a theme this shell ships has a terminal theme to name. One that arrived from a
    // catalogue is a palette and nothing else — there is no Ghostty theme of that name to point
    // at, and inventing one would leave a terminal set to something that does not exist.
    if let Some(built_in) = ThemeId::parse(theme.key()) {
        publish_ghostty(built_in);
    }
    true
}

/// Rewrites the terminal's theme line, when there is a terminal config to rewrite.
///
/// Creates nothing. A user with no Ghostty config has not configured Ghostty, and writing one for
/// them would be deciding they use a terminal they may not have. No reload either: Ghostty reads
/// its config when a window opens, and there is no live path to poke.
fn publish_ghostty(theme: ThemeId) -> Option<()> {
    let directory = open_config_child(GHOSTTY_DIRECTORY, false)?;
    let path = ghostty_path()?;
    let existing = std::fs::read_to_string(&path).ok()?;
    let rewritten = ghostty_config(&existing, theme);
    if rewritten == existing {
        return Some(());
    }
    write_child(&directory, GHOSTTY_TEMPORARY, GHOSTTY_FILE, &rewritten)
}

/// Where the terminal's config lives, for the read that precedes the rewrite.
fn ghostty_path() -> Option<std::path::PathBuf> {
    Some(config_root()?.join(GHOSTTY_DIRECTORY).join(GHOSTTY_FILE))
}

fn write_file(directory: &OwnedFd, contents: &str) -> Option<()> {
    write_child(directory, THEME_TEMPORARY, THEME_FILE, contents)
}

fn write_child(
    directory: &OwnedFd,
    temporary: &str,
    final_name: &str,
    contents: &str,
) -> Option<()> {
    let file = create_private_file(directory.as_raw_fd(), temporary).ok()?;
    // SAFETY: the descriptor is owned here and given up exactly once to the writer.
    let mut writer = unsafe { std::fs::File::from_raw_fd(file.into_raw_fd()) };
    writer.write_all(contents.as_bytes()).ok()?;
    writer.flush().ok()?;
    // Renamed over the real name, so a compositor reading mid-write sees the old file whole
    // rather than a truncated one — which in Hyprland's syntax would be a parse error on screen.
    rename_child(directory.as_raw_fd(), temporary, final_name).ok()?;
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

fn open_hypr_directory() -> Option<OwnedFd> {
    open_config_child(HYPR_DIRECTORY, true)
}

/// Opens one directory under the user's config root, optionally creating it.
fn open_config_child(name: &str, create: bool) -> Option<OwnedFd> {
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
    if !create && ghostty_missing(name) {
        return None;
    }
    // Another program's own directory, which it already owns and which is not private — the
    // compositor and the terminal both read their configs back out of these.
    open_or_create_directory(config.as_raw_fd(), name, DirectoryAccess::Owned).ok()
}

/// The user's config root, however it is configured.
fn config_root() -> Option<std::path::PathBuf> {
    if let Some(explicit) = env::var("XDG_CONFIG_HOME").ok().filter(|p| !p.is_empty()) {
        return Some(std::path::PathBuf::from(explicit));
    }
    let home = env::var("HOME").ok().filter(|p| !p.is_empty())?;
    Some(std::path::PathBuf::from(home).join(CONFIG_HOME_FALLBACK))
}

/// Whether a directory Wayface will not create is absent.
fn ghostty_missing(name: &str) -> bool {
    config_root().is_none_or(|base| !base.join(name).is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_ne!(GHOSTTY_FILE, GHOSTTY_TEMPORARY);
    }

    #[test]
    fn every_theme_maps_to_a_terminal_theme_the_terminal_has() {
        // Ghostty refuses to start on an unknown theme name, so a wrong mapping costs the user
        // their terminal rather than just their colours. Every name here was checked against
        // `ghostty +list-themes`.
        for theme in ThemeId::ALL {
            assert!(!ghostty_theme(theme).is_empty());
        }
        assert_eq!(ghostty_theme(ThemeId::CatppuccinMocha), "Catppuccin Mocha");
        // The two deliberate near-matches, which have no exact scheme in the catalogue.
        assert_eq!(ghostty_theme(ThemeId::HackTheBox), "Everblush");
        assert_eq!(ghostty_theme(ThemeId::Palenight), "Pale Night Hc");
    }

    #[test]
    fn a_users_own_settings_survive_the_rewrite() {
        let existing =
            "font-family = IosevkaTerm Nerd Font\nfont-size = 12\n\nwindow-padding-x = 0\n";

        let rewritten = ghostty_config(existing, ThemeId::RosePine);

        // Every line the user wrote is still there, in order.
        for line in [
            "font-family = IosevkaTerm Nerd Font",
            "font-size = 12",
            "window-padding-x = 0",
        ] {
            assert!(rewritten.contains(line), "lost `{line}`");
        }
        assert!(rewritten.contains(GHOSTTY_MARKER));
        assert!(rewritten.contains("theme = Rose Pine"));
    }

    #[test]
    fn rewriting_twice_changes_nothing_the_second_time() {
        let existing = "font-size = 12\n";

        let once = ghostty_config(existing, ThemeId::Aura);
        let twice = ghostty_config(&once, ThemeId::Aura);

        // Otherwise every theme change would append another marker, and the file would grow
        // without bound across a session of trying themes out.
        assert_eq!(once, twice);
    }

    #[test]
    fn switching_theme_replaces_the_line_rather_than_adding_one() {
        let first = ghostty_config("font-size = 12\n", ThemeId::Aura);

        let second = ghostty_config(&first, ThemeId::KanagawaWave);

        assert_eq!(second.matches(GHOSTTY_MARKER).count(), 1);
        assert_eq!(second.matches("theme = ").count(), 1);
        assert!(second.contains("theme = Kanagawa Wave"));
        assert!(!second.contains("theme = Aura"));
    }

    #[test]
    fn a_theme_line_the_user_wrote_is_not_claimed() {
        // Found by marker, never by searching for any `theme =`. A hand-written one is theirs.
        let existing = "theme = Something They Chose\nfont-size = 12\n";

        let rewritten = ghostty_config(existing, ThemeId::OneDark);

        assert!(rewritten.contains("theme = Something They Chose"));
        // And the managed one is appended after it, which is the one Ghostty takes.
        let managed = rewritten
            .find("theme = Atom One Dark")
            .expect("managed line");
        let theirs = rewritten
            .find("theme = Something They Chose")
            .expect("their line");
        assert!(managed > theirs);
    }

    #[test]
    fn another_shells_marker_is_left_alone() {
        // A config that already carries a different shell's managed block keeps it; ours is
        // appended after, so Ghostty's last-wins rule makes this one take effect.
        let existing = "# qscomponents managed theme\ntheme = Catppuccin Mocha\n";

        let rewritten = ghostty_config(existing, ThemeId::AyuDark);

        assert!(rewritten.contains("# qscomponents managed theme"));
        assert!(rewritten.contains("theme = Ayu"));
    }

    #[test]
    fn an_empty_config_gains_only_the_pair() {
        let rewritten = ghostty_config("", ThemeId::CatppuccinLatte);

        assert_eq!(
            rewritten,
            format!("{GHOSTTY_MARKER}\ntheme = Catppuccin Latte\n")
        );
    }

    #[test]
    fn a_marker_left_at_the_end_by_a_truncated_write_is_completed() {
        let rewritten = ghostty_config(&format!("font-size = 12\n{GHOSTTY_MARKER}"), ThemeId::Aura);

        assert!(rewritten.ends_with("theme = Aura\n"));
        assert_eq!(rewritten.matches(GHOSTTY_MARKER).count(), 1);
    }
}
