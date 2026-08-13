//! Desktop application activation policy.

use crate::platform::apps::AppEntry;
use crate::platform::{gio, process};
use std::fmt;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DesktopActivationPolicy {
    GioThenDirectFallback,
}

struct LaunchRequest<'a> {
    entry: &'a AppEntry,
    policy: DesktopActivationPolicy,
}

#[derive(Debug)]
pub(crate) enum LaunchError {
    NoLaunchMethod,
    Activation(String),
    Direct(process::ProcessError),
    ActivationAndDirect {
        activation: String,
        direct: process::ProcessError,
    },
}

impl fmt::Display for LaunchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoLaunchMethod => {
                write!(formatter, "desktop entry has neither activation nor Exec")
            }
            Self::Activation(error) => formatter.write_str(error),
            Self::Direct(error) => error.fmt(formatter),
            Self::ActivationAndDirect { activation, direct } => {
                write!(
                    formatter,
                    "desktop activation failed ({activation}); direct launch failed ({direct})"
                )
            }
        }
    }
}

trait DesktopActivator {
    fn activate(&mut self, desktop_path: &Path) -> Result<(), String>;
}

trait DirectLauncher {
    fn launch(&mut self, command: process::DirectCommand) -> Result<(), process::ProcessError>;
}

struct GioActivator;

impl DesktopActivator for GioActivator {
    fn activate(&mut self, desktop_path: &Path) -> Result<(), String> {
        gio::activate_desktop_entry(desktop_path)
    }
}

struct ProcessLauncher;

impl DirectLauncher for ProcessLauncher {
    fn launch(&mut self, command: process::DirectCommand) -> Result<(), process::ProcessError> {
        process::spawn(command)
    }
}

pub(crate) fn launch(entry: &AppEntry) -> Result<(), LaunchError> {
    let request = LaunchRequest {
        entry,
        policy: DesktopActivationPolicy::GioThenDirectFallback,
    };
    activate_with(request, &mut GioActivator, &mut ProcessLauncher)
}

fn activate_with(
    request: LaunchRequest<'_>,
    activator: &mut impl DesktopActivator,
    launcher: &mut impl DirectLauncher,
) -> Result<(), LaunchError> {
    let direct_command = || {
        request
            .entry
            .exec
            .as_ref()
            .ok_or(LaunchError::NoLaunchMethod)
            .and_then(|argv| {
                process::command_for(
                    argv,
                    request.entry.terminal,
                    request.entry.working_dir.as_deref(),
                )
                .map_err(process::ProcessError::Command)
                .map_err(LaunchError::Direct)
            })
    };

    if request.entry.dbus_activatable
        && matches!(
            request.policy,
            DesktopActivationPolicy::GioThenDirectFallback
        )
    {
        match activator.activate(&request.entry.desktop_path) {
            Ok(()) => return Ok(()),
            Err(activation) => {
                if request.entry.exec.is_none() {
                    return Err(LaunchError::Activation(activation));
                }
                let command = direct_command()?;
                return launcher
                    .launch(command)
                    .map_err(|direct| LaunchError::ActivationAndDirect { activation, direct });
            }
        }
    }

    let command = direct_command()?;
    launcher.launch(command).map_err(LaunchError::Direct)
}

#[cfg(test)]
mod tests {
    use super::{
        DesktopActivationPolicy, DesktopActivator, DirectLauncher, LaunchRequest, activate_with,
    };
    use crate::platform::apps::AppEntry;
    use crate::platform::process::DirectCommand;
    use std::path::{Path, PathBuf};

    struct RecordingActivator {
        result: Result<(), String>,
        calls: usize,
    }

    impl DesktopActivator for RecordingActivator {
        fn activate(&mut self, _: &Path) -> Result<(), String> {
            self.calls += 1;
            self.result.clone()
        }
    }

    struct RecordingLauncher {
        succeeds: bool,
        calls: usize,
    }

    impl DirectLauncher for RecordingLauncher {
        fn launch(
            &mut self,
            _: DirectCommand,
        ) -> Result<(), crate::platform::process::ProcessError> {
            self.calls += 1;
            if self.succeeds {
                Ok(())
            } else {
                Err(crate::platform::process::ProcessError::Command(
                    "unavailable".into(),
                ))
            }
        }
    }

    fn entry(dbus_activatable: bool, exec: Option<Vec<String>>) -> AppEntry {
        AppEntry {
            comment: String::new(),
            id: "org.test.App".into(),
            name: "App".into(),
            generic_name: String::new(),
            exec,
            terminal: false,
            dbus_activatable,
            icon: None,
            working_dir: None,
            desktop_path: PathBuf::from("/tmp/app.desktop"),
            keywords: String::new(),
        }
    }

    #[test]
    fn dbus_activation_runs_before_direct_fallback() {
        let app = entry(true, Some(vec!["app".into()]));
        let mut activator = RecordingActivator {
            result: Err("unavailable".into()),
            calls: 0,
        };
        let mut launcher = RecordingLauncher {
            succeeds: true,
            calls: 0,
        };

        activate_with(
            LaunchRequest {
                entry: &app,
                policy: DesktopActivationPolicy::GioThenDirectFallback,
            },
            &mut activator,
            &mut launcher,
        )
        .unwrap();

        assert_eq!(activator.calls, 1);
        assert_eq!(launcher.calls, 1);
    }

    #[test]
    fn successful_dbus_activation_skips_direct_execution() {
        let app = entry(true, Some(vec!["app".into()]));
        let mut activator = RecordingActivator {
            result: Ok(()),
            calls: 0,
        };
        let mut launcher = RecordingLauncher {
            succeeds: true,
            calls: 0,
        };

        activate_with(
            LaunchRequest {
                entry: &app,
                policy: DesktopActivationPolicy::GioThenDirectFallback,
            },
            &mut activator,
            &mut launcher,
        )
        .unwrap();

        assert_eq!(activator.calls, 1);
        assert_eq!(launcher.calls, 0);
    }

    #[test]
    fn dbus_only_entry_reports_activation_failure_without_direct_execution() {
        let app = entry(true, None);
        let mut activator = RecordingActivator {
            result: Err("unavailable".into()),
            calls: 0,
        };
        let mut launcher = RecordingLauncher {
            succeeds: true,
            calls: 0,
        };

        assert!(
            activate_with(
                LaunchRequest {
                    entry: &app,
                    policy: DesktopActivationPolicy::GioThenDirectFallback
                },
                &mut activator,
                &mut launcher,
            )
            .is_err()
        );
        assert_eq!(activator.calls, 1);
        assert_eq!(launcher.calls, 0);
    }
}
