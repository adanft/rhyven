//! Which application the desktop opens each kind of thing with, and changing it.
//!
//! The answers are the user's for every program and every desktop, not this shell's: they are kept
//! in the `mimeapps.list` all of them read, through GIO. The terminal is the exception, being no
//! kind of file, and is [`terminal`]'s.

use super::gio::{self, App, OpenError};
use super::process::{self, ProcessError};
use super::{apps, desktop_lists, preferences, terminal};
use std::ffi::{CStr, CString};
use std::fs;
use std::path::{Path, PathBuf};

/// What an application is wanted for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    Browser,
    Mail,
    Images,
    Video,
    Music,
    Pdf,
    Text,
    Files,
    Terminal,
}

impl Role {
    pub(crate) const ALL: [Self; 9] = [
        Self::Browser,
        Self::Mail,
        Self::Images,
        Self::Video,
        Self::Music,
        Self::Pdf,
        Self::Text,
        Self::Files,
        Self::Terminal,
    ];

    /// The type that stands for the role, and the ones that go with it to an application that says
    /// it opens them. A `*` is every type of that family.
    const fn kinds(self) -> Option<(&'static CStr, &'static [&'static str])> {
        Some(match self {
            Self::Browser => (
                c"x-scheme-handler/https",
                &[
                    "x-scheme-handler/http",
                    "text/html",
                    "application/xhtml+xml",
                ],
            ),
            Self::Mail => (c"x-scheme-handler/mailto", &[]),
            Self::Images => (c"image/jpeg", &["image/*"]),
            Self::Video => (c"video/mp4", &["video/*"]),
            Self::Music => (c"audio/mpeg", &["audio/*"]),
            Self::Pdf => (c"application/pdf", &[]),
            Self::Text => (c"text/plain", &[]),
            Self::Files => (c"inode/directory", &[]),
            Self::Terminal => return None,
        })
    }
}

/// What can fill a role, and what does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Choices {
    pub(crate) role: Role,
    pub(crate) current: Option<App>,
    pub(crate) apps: Vec<App>,
}

/// Something that comes before the user's choice, which was kept all the same.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Shadow {
    /// The file or the variable.
    pub(crate) by: String,
    /// The type it decides, when it is not the whole role.
    pub(crate) kind: Option<String>,
}

pub(crate) fn choices(role: Role) -> Choices {
    let (current, mut apps) = match role.kinds() {
        Some((kind, _)) => (gio::default_for(kind), gio::apps_for(kind)),
        None => (terminal::current(), terminal::installed()),
    };
    // One in use without saying it opens this is still the one in use.
    if let Some(current) = &current
        && !apps.iter().any(|app| app.id == current.id)
    {
        apps.push(current.clone());
    }
    apps.sort_by_cached_key(|app| app.name.to_lowercase());
    Choices {
        role,
        current,
        apps,
    }
}

/// Opens a file with the application the desktop has for it. One that runs in a terminal gets the
/// user's: GIO would look for one by itself, among those it knows.
pub(crate) fn open(file: &Path) -> Result<(), OpenError> {
    let in_terminal = gio::terminal_handler(file).and_then(|entry| arguments(&entry, file));
    match in_terminal {
        Some((arguments, folder)) => process::command_for(&arguments, true, folder.as_deref())
            .map_err(ProcessError::Command)
            .and_then(process::spawn)
            .map_err(|error| OpenError::Failed(error.to_string())),
        None => gio::open_with_default(file),
    }
}

/// What an application is run with to open a file, and where. None for what only GIO can put
/// together.
fn arguments(entry: &Path, file: &Path) -> Option<(Vec<String>, Option<PathBuf>)> {
    let app = apps::at(entry)?;
    let mut arguments = app.exec?;
    arguments.push(file.to_str()?.to_owned());
    Some((arguments, app.working_dir))
}

/// Makes `id` the application for a role, and says what keeps it from being so, if anything does.
pub(crate) fn choose(role: Role, id: &str) -> Result<Option<Shadow>, String> {
    let config = preferences::config_home().ok_or("no configuration directory")?;
    choose_in(&config, role, id)
}

fn choose_in(config: &Path, role: Role, id: &str) -> Result<Option<Shadow>, String> {
    let Some((kind, family)) = role.kinds() else {
        let by = terminal::choose(config, id)?;
        return Ok(by.map(|by| Shadow { by, kind: None }));
    };
    let mut kinds = vec![kind.to_owned()];
    let declared = gio::kinds_of(id).into_iter();
    kinds
        .extend(declared.filter(|declared| declared.as_c_str() != kind && among(declared, family)));
    gio::set_default(id, &kinds)?;

    // A desktop's own list is read before the one just written.
    let lists = desktop_lists::own_names("mimeapps.list");
    let is_used = |kind: &CStr| gio::default_for(kind).is_some_and(|app| app.id == id);
    for kind in kinds.iter().filter(|kind| !is_used(kind)) {
        let name = kind.to_string_lossy();
        let mut lists = lists.iter();
        if let Some(list) = lists.find(|list| decides(&config.join(list), &name)) {
            return Ok(Some(Shadow {
                by: list.clone(),
                kind: Some(name.into_owned()),
            }));
        }
    }
    if is_used(kind) {
        Ok(None)
    } else {
        Err("the desktop still names another application".into())
    }
}

fn among(kind: &CString, family: &[&str]) -> bool {
    let kind = kind.to_string_lossy();
    family.iter().any(|member| match member.strip_suffix('*') {
        Some(start) => kind.starts_with(start),
        None => *member == kind,
    })
}

/// Whether a list names an application for a type.
fn decides(list: &Path, kind: &str) -> bool {
    fs::read_to_string(list).is_ok_and(|contents| {
        contents.lines().any(|line| {
            line.split_once('=')
                .is_some_and(|(key, apps)| key.trim() == kind && !apps.trim().is_empty())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::process::Command;

    const FIXTURE: &str = "RHYVEN_DEFAULT_APPS_FIXTURE";

    #[test]
    fn a_family_takes_its_own_types_and_no_others() {
        let among = |kind: &str, family: &[&str]| among(&CString::new(kind).unwrap(), family);
        assert!(among("image/png", &["image/*"]));
        assert!(!among("imagery/png", &["image/*"]));
        assert!(among("text/html", &["text/html"]));
        assert!(!among("text/html5", &["text/html"]));
        assert!(!among("text/plain", &[]));
    }

    #[test]
    fn a_test_build_never_changes_the_defaults_of_whoever_runs_it() {
        assert!(choose(Role::Browser, "anything.desktop").is_err());
    }

    /// GIO reads the environment once and keeps it, so a choice is made in a process of its own.
    #[test]
    fn a_choice_is_kept_for_its_whole_family_and_says_what_comes_before_it() {
        let home = env::temp_dir().join(format!("rhyven-default-apps-{}", std::process::id()));
        let (config, apps) = (home.join("config"), home.join("data/applications"));
        fs::create_dir_all(&config).unwrap();
        fs::create_dir_all(&apps).unwrap();
        for (id, kinds) in [
            ("one", "image/jpeg;image/png;text/html;"),
            ("two", "image/jpeg;image/png;image/webp;text/html;"),
            ("three", "text/plain;\nTerminal=true"),
        ] {
            let entry = format!(
                "[Desktop Entry]\nType=Application\nName={id}\nExec=true %f\nMimeType={kinds}\n"
            );
            fs::write(apps.join(format!("{id}.desktop")), entry).unwrap();
        }
        // What `update-desktop-database` leaves, and all GIO looks applications up in.
        let index = "[MIME Cache]\nimage/jpeg=one.desktop;two.desktop;\n\
                     image/png=one.desktop;two.desktop;\nimage/webp=two.desktop;\n\
                     text/html=one.desktop;two.desktop;\n\
                     text/plain=three.desktop;\n";
        fs::write(apps.join("mimeinfo.cache"), index).unwrap();
        let common = "[Default Applications]\nimage/jpeg=one.desktop\ntext/html=one.desktop\n";
        fs::write(config.join("mimeapps.list"), common).unwrap();
        let own = "[Default Applications]\nimage/png=one.desktop\n";
        fs::write(config.join("somewhere-mimeapps.list"), own).unwrap();

        let mut command = Command::new(env::current_exe().unwrap());
        command
            .args(["--exact", "platform::default_apps::tests::choice_fixture"])
            .env(FIXTURE, &config)
            .env("XDG_CONFIG_HOME", &config)
            .env("XDG_DATA_HOME", home.join("data"))
            .env("XDG_DATA_DIRS", home.join("none"))
            .env("XDG_CONFIG_DIRS", home.join("none"))
            .env("XDG_CURRENT_DESKTOP", "Somewhere:Else");
        let output = command.output().unwrap();
        let kept = fs::read_to_string(config.join("mimeapps.list")).unwrap();
        let untouched = fs::read_to_string(config.join("somewhere-mimeapps.list")).unwrap();
        fs::remove_dir_all(&home).unwrap();
        let said =
            String::from_utf8_lossy(&output.stderr) + String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{said}");
        for line in ["image/jpeg=two", "image/webp=two", "text/html=one"] {
            assert!(kept.contains(line), "{line} in {kept}");
        }
        assert_eq!(untouched, own, "a desktop's own list is not this shell's");
    }

    #[test]
    fn choice_fixture() {
        let Some(config) = env::var_os(FIXTURE).map(PathBuf::from) else {
            return;
        };
        let before = choices(Role::Images);
        let names = |choices: &Choices| {
            let apps = choices.apps.iter();
            apps.map(|app| app.name.clone()).collect::<Vec<_>>()
        };
        assert_eq!(names(&before), ["one", "two"]);
        assert_eq!(before.current.unwrap().id, "one.desktop");

        let file = config.join("notes");
        fs::write(&file, "words").unwrap();
        let entry = gio::terminal_handler(&file).expect("one that runs in a terminal");
        let expected = vec!["true".to_owned(), file.display().to_string()];
        assert_eq!(arguments(&entry, &file), Some((expected, None)));
        assert_eq!(
            gio::terminal_handler(&config),
            None,
            "nothing opens folders"
        );

        let shadow = choose_in(&config, Role::Images, "two.desktop").unwrap();
        let expected = Shadow {
            by: "somewhere-mimeapps.list".into(),
            kind: Some("image/png".into()),
        };
        assert_eq!(shadow, Some(expected));
        assert_eq!(choices(Role::Images).current.unwrap().id, "two.desktop");

        fs::remove_file(config.join("somewhere-mimeapps.list")).unwrap();
        assert_eq!(choose_in(&config, Role::Images, "two.desktop"), Ok(None));
        assert!(choose_in(&config, Role::Images, "gone.desktop").is_err());
        fs::write(
            config.join("somewhere-mimeapps.list"),
            "[Default Applications]\nimage/png=one.desktop\n",
        )
        .unwrap();
    }
}
