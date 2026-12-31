//! What a desktop calls the lists of its own that it reads before the ones every desktop shares, such
//! as `hyprland-mimeapps.list` before `mimeapps.list`.

/// For each desktop this session says it is, in its own order.
pub(super) fn own_names(list: &str) -> Vec<String> {
    names(
        &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
        list,
    )
}

fn names(desktops: &str, list: &str) -> Vec<String> {
    desktops
        .split(':')
        .filter(|desktop| !desktop.is_empty() && !desktop.contains('/'))
        .map(|desktop| format!("{}-{list}", desktop.to_ascii_lowercase()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_desktop_names_a_file_and_never_a_way_out_of_the_folder() {
        assert_eq!(
            names("ubuntu:GNOME::../x", "mimeapps.list"),
            ["ubuntu-mimeapps.list", "gnome-mimeapps.list"]
        );
        assert!(names("", "mimeapps.list").is_empty());
    }
}
