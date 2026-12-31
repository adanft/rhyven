use crate::features::controlcenter::model::Tab;
use std::path::PathBuf;

pub(crate) const USAGE: &str = "Usage: rhyven [command]\n\nWithout a command, run the resident desktop shell service.\n\nOptions:\n  -h, --help            Print this usage message and exit\n  -V, --version         Print version information and exit\n\nCommands:\n  polkit                Run the optional native authentication agent\n  notifications         Open the control center on the Notifications tab\n  launcher              Show the application launcher\n  screenshot            Show local screenshot options\n  wallpaper             Show local wallpaper selection\n  powermenu             Show session and power actions\n  calendar [X Y]        Show the calendar panel, optionally anchored at X Y\n  lock                  Cover the session until the password opens it\n  controlcenter [X] [TAB]  Show the unified control center, centered on screen x X. TAB opens\n                        on one of home, ethernet, wifi, bluetooth, microphone,\n                        sound, notifications\n  settings              Show live bar and session settings\n  files [FOLDER]        Open a file manager window\n  files --select FILE...  Open the folder of a file with it picked\n  theme                 Show the theme chooser\n  theme list            List themes\n  theme NAME            Select a theme\n  traymenu SVC PATH [X Y]  Show a tray item's own menu\n\nLegacy utility flags:\n  --resolve-icon=NAME   Print the resolved icon path\n  --decode-icon=PATH    Validate and decode an icon\n  --list-apps           List discovered applications";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Help,
    Version,
    Service,
    AuthAgent,
    Notifications,
    Launcher,
    Screenshot,
    Wallpaper,
    PowerMenu,
    Settings,
    /// A file manager window, opened on a folder or on the user's home.
    Files {
        folder: Option<PathBuf>,
    },
    /// A file manager window on the folder these are in, with them picked.
    FilesSelect {
        files: Vec<PathBuf>,
    },
    /// Answers applications that want a file shown. Internal: started by the bus.
    FilesService,
    Calendar {
        anchor: Option<(i32, i32)>,
    },
    /// Cover every output until the account's password is typed. One process per lock, living
    /// for as long as the screen is covered.
    Lock {
        /// A descriptor to write one newline to once the compositor has confirmed the screen is
        /// covered. Passed by whoever needs to know *when*, which today is the resident service
        /// holding sleep off until the lock is genuinely up. Absent when a person typed the
        /// command, because nobody is waiting on a pipe.
        ready_fd: Option<i32>,
    },
    /// A tray item's menu, addressed by the bus name and object path the bar already resolved.
    TrayMenu {
        service: String,
        path: String,
        /// Where the icon that opened it sits, so the menu appears under it. Absent when the
        /// command was typed rather than pressed, and the menu centers itself instead.
        anchor: Option<(i32, i32)>,
    },
    /// Carries the screen x of the bar module that opened it, so the panel hangs under that
    /// module rather than in the middle of the screen. Absent when typed by hand.
    ControlCenter {
        anchor_x: Option<i32>,
        /// Where the bar this was opened from ends, so the panel hangs under that bar rather than
        /// under a height written down in another process.
        bar_bottom: Option<i32>,
        /// Which tab to open directly on. Absent opens on `Home`.
        tab: Option<Tab>,
    },
    ThemeSelector,
    /// Print the available themes and which one is selected.
    ThemeList,
    /// Select a theme by its stored key.
    ThemeSet(String),
    /// The detached half of a screenshot capture, spawned by the overlay for itself. Internal:
    /// not in the usage text, because no person composes it — the overlay does.
    ScreenshotCapture {
        target: String,
        include_cursor: bool,
        delay_seconds: u8,
        output_name: Option<String>,
    },
    ResolveIcon(String),
    DecodeIcon(PathBuf),
    ListApps,
    /// Every playing stream as the sound server describes it, which is not what the PulseAudio
    /// shim repeats. The diagnostic for a row wearing the wrong name or the wrong picture.
    ListStreams,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ParseError {
    UnknownCommand(String),
    UnexpectedArguments(String),
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownCommand(command) => {
                write!(
                    formatter,
                    "unknown command `{command}`; run `rhyven --help` for usage"
                )
            }
            Self::UnexpectedArguments(command) => {
                write!(formatter, "command `{command}` does not accept arguments")
            }
        }
    }
}

pub(crate) fn parse(arguments: impl IntoIterator<Item = String>) -> Result<Command, ParseError> {
    let arguments: Vec<_> = arguments.into_iter().collect();
    if arguments
        .first()
        .is_some_and(|argument| argument == "polkit")
    {
        return if arguments.len() == 1 {
            Ok(Command::AuthAgent)
        } else {
            Err(ParseError::UnexpectedArguments("polkit".into()))
        };
    }

    if let Some(icon_name) = arguments
        .iter()
        .find_map(|argument| argument.strip_prefix("--resolve-icon=").map(str::to_owned))
    {
        return Ok(Command::ResolveIcon(icon_name));
    }
    if let Some(icon_path) = arguments
        .iter()
        .find_map(|argument| argument.strip_prefix("--decode-icon=").map(PathBuf::from))
    {
        return Ok(Command::DecodeIcon(icon_path));
    }
    if arguments
        .first()
        .is_some_and(|argument| argument == "--list-apps")
    {
        return Ok(Command::ListApps);
    }
    if arguments
        .first()
        .is_some_and(|argument| argument == "--list-streams")
    {
        return Ok(Command::ListStreams);
    }

    match arguments.as_slice() {
        [] => Ok(Command::Service),
        [flag] if matches!(flag.as_str(), "-h" | "--help" | "help") => Ok(Command::Help),
        [flag] if matches!(flag.as_str(), "-V" | "--version") => Ok(Command::Version),
        [command] if command == "notifications" => Ok(Command::Notifications),
        [command] if command == "launcher" => Ok(Command::Launcher),
        [command] if command == "screenshot" => Ok(Command::Screenshot),
        [command] if command == "wallpaper" => Ok(Command::Wallpaper),
        [command] if command == "powermenu" => Ok(Command::PowerMenu),
        [command] if command == "settings" => Ok(Command::Settings),
        [command] if command == "files" => Ok(Command::Files { folder: None }),
        [command, flag] if command == "files" && flag == "--service" => Ok(Command::FilesService),
        [command, flag, files @ ..]
            if command == "files" && flag == "--select" && !files.is_empty() =>
        {
            Ok(Command::FilesSelect {
                files: files.iter().map(PathBuf::from).collect(),
            })
        }
        // A folder whose name starts like an option can be given as `./--name`.
        [command, folder] if command == "files" && !folder.starts_with("--") => {
            Ok(Command::Files {
                folder: Some(folder.into()),
            })
        }
        [command] if command == "calendar" => Ok(Command::Calendar { anchor: None }),
        [command, x, y] if command == "calendar" => Ok(Command::Calendar {
            anchor: x.parse().ok().zip(y.parse().ok()),
        }),
        [command] if command == "lock" => Ok(Command::Lock { ready_fd: None }),
        // Internal, and not in the usage text. Only the one descriptor the resident actually
        // places is accepted: any other number is refused rather than adopted, because adopting
        // an arbitrary one would hand a descriptor this process already owns — the checker's
        // pipe among them — to something that closes it. A number that will not parse is refused
        // the same way, since silently locking without ever answering would leave whoever asked
        // waiting out their whole deadline.
        [command, flag, number] if command == "lock" && flag == "--ready-fd" => number
            .parse::<i32>()
            .ok()
            .filter(|fd| *fd == crate::platform::process::READY_FD)
            .map(|fd| Command::Lock { ready_fd: Some(fd) })
            .ok_or_else(|| ParseError::UnexpectedArguments("lock".into())),
        // Two arguments, and both required: a menu addressed to half an item would ask a bus name
        // about an object it never exported.
        [command, service, path] if command == "traymenu" => Ok(Command::TrayMenu {
            service: service.to_string(),
            path: path.to_string(),
            anchor: None,
        }),
        // The bar adds where the icon is. A coordinate that will not parse is dropped rather
        // than refused: the menu is still worth opening, just in the middle.
        [command, service, path, x, y] if command == "traymenu" => Ok(Command::TrayMenu {
            service: service.to_string(),
            path: path.to_string(),
            anchor: x.parse().ok().zip(y.parse().ok()),
        }),
        [command] if command == "controlcenter" => Ok(Command::ControlCenter {
            anchor_x: None,
            bar_bottom: None,
            tab: None,
        }),
        // One argument is either the anchor or the tab, and it cannot be both: no tab is
        // written as a number. Deciding by shape rather than by position is what lets a person
        // type `controlcenter wifi` without also having to know where the panel should hang.
        [command, one] if command == "controlcenter" && Tab::from_token(one).is_some() => {
            Ok(Command::ControlCenter {
                anchor_x: None,
                bar_bottom: None,
                tab: Tab::from_token(one),
            })
        }
        // A coordinate that will not parse is dropped rather than refused, exactly as the tray
        // menu's is: the panel is still worth opening, just at its resting place.
        [command, x] if command == "controlcenter" => Ok(Command::ControlCenter {
            anchor_x: x.parse().ok(),
            bar_bottom: None,
            tab: None,
        }),
        // Where the module sits and where the bar ends. Two numbers, told from the pair below by
        // shape rather than by position — no tab is written as a number, which is the same rule
        // the single argument above already turns on.
        [command, x, y] if command == "controlcenter" && y.parse::<i32>().is_ok() => {
            Ok(Command::ControlCenter {
                anchor_x: x.parse().ok(),
                bar_bottom: y.parse().ok(),
                tab: None,
            })
        }
        [command, x, tab] if command == "controlcenter" => Ok(Command::ControlCenter {
            anchor_x: x.parse().ok(),
            bar_bottom: None,
            tab: Tab::from_token(tab),
        }),
        // All three, which is what the bar sends when a module opens its tab.
        [command, x, y, tab] if command == "controlcenter" => Ok(Command::ControlCenter {
            anchor_x: x.parse().ok(),
            bar_bottom: y.parse().ok(),
            tab: Tab::from_token(tab),
        }),
        [command, rest @ ..] if command == "screenshot-capture" => match rest {
            [target, cursor, delay] | [target, cursor, delay, _] => {
                Ok(Command::ScreenshotCapture {
                    target: target.clone(),
                    include_cursor: cursor == "1",
                    delay_seconds: delay.parse().unwrap_or(0),
                    output_name: rest.get(3).cloned(),
                })
            }
            _ => Err(ParseError::UnknownCommand(command.clone())),
        },
        [command] if command == "theme" => Ok(Command::ThemeSelector),
        // `list` before the name arm, so it can never be read as a theme called "list" — no
        // theme is keyed that, and the listing is what scripts were reading from bare `theme`
        // before the chooser took that spelling.
        [command, name] if command == "theme" && name == "list" => Ok(Command::ThemeList),
        [command, name] if command == "theme" => Ok(Command::ThemeSet(name.clone())),
        [command, ..]
            if matches!(
                command.as_str(),
                "notifications"
                    | "launcher"
                    | "screenshot"
                    | "wallpaper"
                    | "powermenu"
                    | "settings"
                    | "files"
                    | "calendar"
                    | "lock"
                    | "-h"
                    | "--help"
                    | "help"
                    | "-V"
                    | "--version"
            ) =>
        {
            Err(ParseError::UnexpectedArguments(command.clone()))
        }
        [command, ..] => Err(ParseError::UnknownCommand(command.clone())),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn polkit_is_an_independent_argument_free_command() {
        assert_eq!(
            super::parse(["polkit".to_owned()]),
            Ok(super::Command::AuthAgent)
        );
        for argument in [
            "extra",
            "--sanitized",
            "--resolve-icon=fixture",
            "--decode-icon=fixture",
            "--list-apps",
            "--list-streams",
        ] {
            assert_eq!(
                super::parse(["polkit".to_owned(), argument.to_owned()]),
                Err(super::ParseError::UnexpectedArguments("polkit".into()))
            );
        }
        assert_eq!(
            super::parse(Vec::<String>::new()),
            Ok(super::Command::Service)
        );
    }
    #[test]
    fn old_auth_agent_command_is_not_an_alias() {
        assert_eq!(
            super::parse(["auth-agent".into()]),
            Err(super::ParseError::UnknownCommand("auth-agent".into()))
        );
    }

    #[test]
    fn usage_advertises_polkit_not_the_old_command() {
        assert!(super::USAGE.contains("\n  polkit "));
        assert!(!super::USAGE.contains("auth-agent"));
    }
    use super::{Command, ParseError, Tab, parse};
    use std::path::PathBuf;

    #[test]
    fn no_arguments_start_the_resident_service() {
        assert_eq!(parse([]), Ok(Command::Service));
    }

    /// One argument decides by shape, not by position: a number is where the panel hangs, a word
    /// is which tab it opens on, and neither can be read as the other.
    #[test]
    fn a_lone_control_center_argument_is_read_as_what_it_looks_like() {
        assert_eq!(
            parse(["controlcenter".into(), "wifi".into()]),
            Ok(Command::ControlCenter {
                anchor_x: None,
                bar_bottom: None,
                tab: Some(Tab::Wifi)
            })
        );
        assert_eq!(
            parse(["controlcenter".into(), "notifications".into()]),
            Ok(Command::ControlCenter {
                anchor_x: None,
                bar_bottom: None,
                tab: Some(Tab::Notifications)
            })
        );
        assert_eq!(
            parse(["controlcenter".into(), "500".into()]),
            Ok(Command::ControlCenter {
                anchor_x: Some(500),
                bar_bottom: None,
                tab: None
            })
        );
    }

    /// What the bar sends: where the module sits, where the bar ends, and which tab it is about.
    #[test]
    fn the_bar_sends_the_anchor_its_own_end_and_the_card() {
        assert_eq!(
            parse([
                "controlcenter".into(),
                "1620".into(),
                "54".into(),
                "brightness".into()
            ]),
            Ok(Command::ControlCenter {
                anchor_x: Some(1620),
                bar_bottom: Some(54),
                tab: Some(Tab::Home)
            })
        );
        // And without a tab, which is what a module that opens Home sends.
        assert_eq!(
            parse(["controlcenter".into(), "1620".into(), "54".into()]),
            Ok(Command::ControlCenter {
                anchor_x: Some(1620),
                bar_bottom: Some(54),
                tab: None
            })
        );
    }

    /// Two arguments are told apart by shape, not by position.
    #[test]
    fn a_second_control_center_argument_is_read_as_what_it_looks_like() {
        assert_eq!(
            parse(["controlcenter".into(), "1620".into(), "wifi".into()]),
            Ok(Command::ControlCenter {
                anchor_x: Some(1620),
                bar_bottom: None,
                tab: Some(Tab::Wifi)
            })
        );
    }

    /// A tab nobody has is still worth opening the panel for.
    #[test]
    fn an_unknown_card_opens_the_whole_panel_rather_than_nothing() {
        assert_eq!(
            parse(["controlcenter".into(), "1620".into(), "toaster".into()]),
            Ok(Command::ControlCenter {
                anchor_x: Some(1620),
                bar_bottom: None,
                tab: None
            })
        );
    }

    #[test]
    fn launcher_command_selects_the_launcher() {
        assert_eq!(parse(["launcher".into()]), Ok(Command::Launcher));
        assert_eq!(parse(["lock".into()]), Ok(Command::Lock { ready_fd: None }));
    }

    #[test]
    fn files_opens_on_one_folder_or_on_none_named() {
        assert_eq!(parse(["files".into()]), Ok(Command::Files { folder: None }));
        assert_eq!(
            parse(["files".into(), "/tmp".into()]),
            Ok(Command::Files {
                folder: Some("/tmp".into())
            })
        );
        let files = |arguments: &[&str]| {
            let arguments = arguments.iter().map(|argument| (*argument).to_owned());
            parse(std::iter::once("files".to_owned()).chain(arguments))
        };
        assert_eq!(files(&["--service"]), Ok(Command::FilesService));
        assert_eq!(
            files(&["--select", "/a", "/b"]),
            Ok(Command::FilesSelect {
                files: vec!["/a".into(), "/b".into()]
            })
        );
        for wrong in ["--select", "--other"] {
            assert!(files(&[wrong]).is_err(), "{wrong}");
        }
        assert_eq!(
            parse(["files".into(), "/tmp".into(), "/etc".into()]),
            Err(ParseError::UnexpectedArguments("files".into()))
        );
    }

    /// What `install.sh` puts in place runs commands this program has.
    #[test]
    fn the_installed_files_start_the_file_manager() {
        let entry = include_str!("../desktop/rhyven-files.desktop");
        let service = include_str!("../desktop/rhyven.FileManager1.service");
        let run = |text: &str, folder: &str| {
            let line = text.lines().find_map(|line| line.strip_prefix("Exec="));
            let line = line.expect("a command").replace("%f", folder);
            parse(line.split(' ').skip(1).map(str::to_owned))
        };
        let folder = Some("/tmp".into());
        assert_eq!(run(entry, "/tmp"), Ok(Command::Files { folder }));
        assert_eq!(run(service, ""), Ok(Command::FilesService));
        let name = format!("\nName={}\n", crate::platform::file_manager1::NAME);
        assert!(service.contains(&name));
    }

    #[test]
    fn a_lock_told_where_to_report_carries_that_descriptor() {
        assert_eq!(
            parse(["lock".into(), "--ready-fd".into(), "3".into()]),
            Ok(Command::Lock { ready_fd: Some(3) })
        );
    }

    #[test]
    fn a_ready_descriptor_that_is_not_a_descriptor_is_refused() {
        // Refused rather than ignored: a lock that came up without answering would leave the
        // service that opened the pipe holding sleep off until its deadline ran out.
        for argument in ["-1", "three", ""] {
            assert!(parse(["lock".into(), "--ready-fd".into(), argument.into()]).is_err());
        }
    }

    #[test]
    fn only_the_descriptor_the_service_places_is_accepted() {
        // Any other number names a descriptor this process opened for itself, and the checker's
        // own pipes are among them — adopting one would hand it to something that closes it, and
        // close it a second time on the way out. The number the service uses is the only one
        // that can be the pipe it opened.
        for number in ["0", "1", "2", "4", "5", "10", "1024"] {
            assert!(
                parse(["lock".into(), "--ready-fd".into(), number.into()]).is_err(),
                "descriptor {number} must be refused"
            );
        }
        assert_eq!(
            parse([
                "lock".into(),
                "--ready-fd".into(),
                crate::platform::process::READY_FD.to_string()
            ]),
            Ok(Command::Lock {
                ready_fd: Some(crate::platform::process::READY_FD)
            })
        );
    }

    #[test]
    fn notifications_command_is_recognized() {
        assert_eq!(parse(["notifications".into()]), Ok(Command::Notifications));
    }

    #[test]
    fn screenshot_command_is_recognized() {
        assert_eq!(parse(["screenshot".into()]), Ok(Command::Screenshot));
    }

    #[test]
    fn wallpaper_command_is_recognized() {
        assert_eq!(parse(["wallpaper".into()]), Ok(Command::Wallpaper));
    }

    #[test]
    fn settings_command_is_recognized_and_rejects_extra_arguments() {
        assert_eq!(parse(["settings".into()]), Ok(Command::Settings));
        assert_eq!(
            parse(["settings".into(), "extra".into()]),
            Err(ParseError::UnexpectedArguments("settings".into()))
        );
        assert!(super::USAGE.contains("\n  settings "));
    }

    #[test]
    fn theme_opens_the_chooser_and_its_arguments_list_or_select() {
        // One word for the visual thing, as every other panel gets; the machine-readable
        // listing and the direct selection ride behind it as arguments.
        assert_eq!(parse(["theme".into()]), Ok(Command::ThemeSelector));
        assert_eq!(
            parse(["theme".into(), "list".into()]),
            Ok(Command::ThemeList)
        );
        assert_eq!(
            parse(["theme".into(), "rose-pine".into()]),
            Ok(Command::ThemeSet("rose-pine".into()))
        );
        // The old spelling is gone, not quietly aliased.
        assert_eq!(
            parse(["themeselector".into()]),
            Err(ParseError::UnknownCommand("themeselector".into()))
        );
    }

    #[test]
    fn unknown_command_is_rejected_actionably() {
        let error = parse(["unknown".into()]).unwrap_err();
        assert_eq!(error, ParseError::UnknownCommand("unknown".into()));
        assert!(
            error.to_string().contains("rhyven --help"),
            "error should direct users to --help, not bare rhyven: {error}"
        );
    }

    #[test]
    fn help_and_version_flags_are_recognized_and_reject_extra_arguments() {
        for flag in ["-h", "--help", "help"] {
            assert_eq!(parse([flag.into()]), Ok(Command::Help));
            assert_eq!(
                parse([flag.into(), "extra".into()]),
                Err(ParseError::UnexpectedArguments(flag.into()))
            );
        }
        for flag in ["-V", "--version"] {
            assert_eq!(parse([flag.into()]), Ok(Command::Version));
            assert_eq!(
                parse([flag.into(), "extra".into()]),
                Err(ParseError::UnexpectedArguments(flag.into()))
            );
        }
        assert!(super::USAGE.contains("--help"));
        assert!(super::USAGE.contains("--version"));
        assert!(super::USAGE.contains("calendar"));
    }

    #[test]
    fn calendar_and_powermenu_validate_their_arguments() {
        assert_eq!(parse(["powermenu".into()]), Ok(Command::PowerMenu));
        assert_eq!(
            parse(["powermenu".into(), "extra".into()]),
            Err(ParseError::UnexpectedArguments("powermenu".into()))
        );
        assert_eq!(
            parse(["calendar".into()]),
            Ok(Command::Calendar { anchor: None })
        );
        assert_eq!(
            parse(["calendar".into(), "100".into(), "40".into()]),
            Ok(Command::Calendar {
                anchor: Some((100, 40))
            })
        );
        assert_eq!(
            parse(["calendar".into(), "100".into()]),
            Err(ParseError::UnexpectedArguments("calendar".into()))
        );
    }

    #[test]
    fn legacy_utility_flags_remain_available() {
        assert_eq!(
            parse(["--resolve-icon=example".into()]),
            Ok(Command::ResolveIcon("example".into()))
        );
        assert_eq!(
            parse(["--decode-icon=/tmp/example.png".into()]),
            Ok(Command::DecodeIcon(PathBuf::from("/tmp/example.png")))
        );
        assert_eq!(parse(["--list-apps".into()]), Ok(Command::ListApps));
    }
}
