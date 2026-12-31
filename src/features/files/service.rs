//! What the bus starts when an application wants a file shown in its folder.
//!
//! It draws nothing: each request becomes a window of its own, like any other `rhyven files`, which
//! outlives it. It waits a little in case there is more to show, and the bus starts it again after.

use crate::platform::file_manager1::{FileManager1, NAME, Request};
use crate::platform::glib_context::GlibContext;
use crate::platform::log::{self, Level};
use crate::platform::process::{self, DirectCommand};
use crate::platform::system_bus::SystemBus;
use crate::platform::timer::{PollFd, poll};
use crate::platform::uri;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long it waits for another request.
const PATIENCE: Duration = Duration::from_secs(30);
/// For a request already on its way when the name was given back.
const GRACE: Duration = Duration::from_millis(300);
/// One request for more windows than this is a mistake, or not meant well.
const MAX_WINDOWS: usize = 10;

pub(crate) fn run() -> Result<(), String> {
    let program = std::env::current_exe()
        .map_err(|error| format!("cannot tell where this program is: {error}"))?;
    let context = GlibContext::new().ok_or("unable to create a GLib context")?;
    let (bus, mut manager) = context
        .with_thread_default(|| {
            let bus = SystemBus::connect_session()?;
            let manager = FileManager1::claim(&bus)?;
            Some((bus, manager))
        })
        .ok_or("the session bus is not available")?;
    let mut until = Instant::now() + PATIENCE;
    let mut leaving = false;
    loop {
        turn(&context, until.saturating_duration_since(Instant::now()))?;
        for arguments in manager.drain().iter().flat_map(openings) {
            let window = DirectCommand::direct(program.clone(), arguments);
            if let Err(error) = process::spawn(window) {
                log::line(Level::Error, "files.show", &error.to_string());
            }
            if !leaving {
                until = Instant::now() + PATIENCE;
            }
        }
        process::reap();
        if bus.is_closed() || (leaving && Instant::now() >= until) {
            return Ok(());
        }
        if !leaving && manager.lost() {
            return Err(format!("another file manager answers for {NAME}"));
        }
        if !leaving && Instant::now() >= until {
            manager.retire();
            until = Instant::now() + GRACE;
            leaving = true;
        }
    }
}

/// Waits for the bus, no longer than `most`, and hears what it says.
fn turn(context: &GlibContext, most: Duration) -> Result<(), String> {
    let plan = context.prepare_poll()?;
    let mut fds: Vec<PollFd> = plan
        .fds()
        .map(|(fd, events)| PollFd {
            fd,
            events,
            revents: 0,
        })
        .collect();
    // Rounded up, or the last fraction of a millisecond would be spent spinning.
    let most = most.as_millis() as i32 + 1;
    let timeout = match plan.timeout() {
        wait if wait < 0 => most,
        wait => wait.min(most),
    };
    // SAFETY: the array is live and of the length given. An interrupted wait leaves nothing ready.
    unsafe { poll(fds.as_mut_ptr(), fds.len(), timeout) };
    let ready: Vec<i16> = fds.iter().map(|fd| fd.revents).collect();
    context.complete_poll(plan, &ready)
}

/// The arguments of each window a request takes: one to a folder, with everything asked for in it
/// picked. As addresses, which hold any name a disk can.
fn openings(request: &Request) -> Vec<Vec<OsString>> {
    let address = |path: &Path| OsString::from(uri::from_path(path));
    let mut windows: Vec<(PathBuf, Vec<OsString>)> = Vec::new();
    let (paths, picking) = match request {
        Request::Folders(paths) => (paths, false),
        Request::Items(paths) => (paths, true),
    };
    for path in paths {
        // The root is in no folder, and is shown as one.
        let above = path.parent().filter(|_| picking);
        let folder = above.unwrap_or(path);
        let known = windows.iter().position(|(open, _)| open == folder);
        let at = match known {
            Some(at) => at,
            None if windows.len() == MAX_WINDOWS => continue,
            None => {
                let start: Vec<OsString> = match above {
                    Some(_) => vec!["files".into(), "--select".into()],
                    None => vec!["files".into(), address(path)],
                };
                windows.push((folder.to_owned(), start));
                windows.len() - 1
            }
        };
        if above.is_some() {
            windows[at].1.push(address(path));
        }
    }
    windows
        .into_iter()
        .map(|(_, arguments)| arguments)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_folder_gets_one_window_with_all_that_was_asked_for_in_it() {
        let items = |paths: &[&str]| Request::Items(paths.iter().map(PathBuf::from).collect());
        assert_eq!(
            openings(&items(&["/a/x y", "/b/z", "/a/w"])),
            [
                vec!["files", "--select", "file:///a/x%20y", "file:///a/w"],
                vec!["files", "--select", "file:///b/z"],
            ]
        );
        assert_eq!(openings(&items(&["/"])), [["files", "file:///"]]);
        let folders = Request::Folders(vec!["/a".into(), "/b".into(), "/a".into()]);
        assert_eq!(
            openings(&folders),
            [["files", "file:///a"], ["files", "file:///b"]]
        );
        let many: Vec<PathBuf> = (0..50).map(|at| format!("/{at}/x").into()).collect();
        assert_eq!(openings(&Request::Items(many)).len(), MAX_WINDOWS);
    }
}
