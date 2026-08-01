use std::path::PathBuf;

pub(crate) const USAGE: &str = "Usage: wayface <command>\n\nCommands:\n  launcher              Show the application launcher\n  screenshot            Screenshot interface (not implemented yet)\n\nLegacy utility flags:\n  --resolve-icon=NAME   Print the resolved icon path\n  --decode-icon=PATH    Validate and decode an icon\n  --list-apps           List discovered applications";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Help,
    Launcher,
    Screenshot,
    ResolveIcon(String),
    DecodeIcon(PathBuf),
    ListApps,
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
                    "unknown command `{command}`; run `wayface` for usage"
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

    match arguments.as_slice() {
        [] => Ok(Command::Help),
        [command] if command == "launcher" => Ok(Command::Launcher),
        [command] if command == "screenshot" => Ok(Command::Screenshot),
        [command, ..] if command == "launcher" || command == "screenshot" => {
            Err(ParseError::UnexpectedArguments(command.clone()))
        }
        [command, ..] => Err(ParseError::UnknownCommand(command.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::{Command, ParseError, parse};
    use std::path::PathBuf;

    #[test]
    fn no_arguments_show_help() {
        assert_eq!(parse([]), Ok(Command::Help));
    }

    #[test]
    fn launcher_command_selects_the_launcher() {
        assert_eq!(parse(["launcher".into()]), Ok(Command::Launcher));
    }

    #[test]
    fn screenshot_command_is_recognized() {
        assert_eq!(parse(["screenshot".into()]), Ok(Command::Screenshot));
    }

    #[test]
    fn unknown_command_is_rejected_actionably() {
        assert_eq!(
            parse(["unknown".into()]),
            Err(ParseError::UnknownCommand("unknown".into()))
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
