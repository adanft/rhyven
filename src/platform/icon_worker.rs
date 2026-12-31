//! Bounded background icon lookup and decode work.
//!
//! The worker owns all image-decoder FFI and file use. The
//! Wayland event-loop thread owns scene state and GLES uploads. Jobs are capped
//! at 16 and results at 8; a full job queue leaves the glyph fallback in place
//! for a later nonblocking retry, while the worker waits to deliver accepted
//! decoded results.

use crate::platform::apps;
use crate::platform::icon::{IconPixels, decode, resolve, resolve_first, resolve_in_dir};
use crate::platform::wake::WakeChannel;
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::thread::{self, JoinHandle};

const JOB_CAPACITY: usize = 16;
const RESULT_CAPACITY: usize = 8;

/// Identifies a reusable scale-specific icon bitmap.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IconBitmapKey {
    pub desktop_entry: String,
    pub icon_name: String,
    /// What the icon is of in general, for a theme that has nothing so particular: the document a
    /// PDF is, the folder a music folder is. Empty where there is no such thing to say.
    pub generic_icon_name: String,
    /// Only notifications opt into matching the sender against desktop `Name`.
    pub fallback_app_name: String,
    /// A directory searched before any installed theme, or empty for none. Tray items publish
    /// one when their icons live outside every theme, and it is part of the key because the same
    /// name may resolve differently under different directories.
    pub theme_dir: String,
    pub width: u32,
    pub height: u32,
}

/// Tags a bitmap request with the cache state that admitted it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IconRequest {
    pub key: IconBitmapKey,
    pub generation: u64,
}

pub struct DecodedIcon {
    pub request: IconRequest,
    pub pixels: Result<IconPixels, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    Accepted,
    Full,
    Closed,
}

pub struct IconWorker {
    jobs: Option<SyncSender<IconRequest>>,
    results: Option<Receiver<DecodedIcon>>,
    wake: Arc<WakeChannel>,
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl IconWorker {
    pub fn new() -> Result<Self, String> {
        let wake = Arc::new(WakeChannel::new().map_err(|error| format!("icon worker {error}"))?);
        let cancelled = Arc::new(AtomicBool::new(false));
        let (job_sender, job_receiver) = mpsc::sync_channel(JOB_CAPACITY);
        let (result_sender, result_receiver) = mpsc::sync_channel(RESULT_CAPACITY);
        let worker_wake = Arc::clone(&wake);
        let worker_cancelled = Arc::clone(&cancelled);
        let thread = thread::Builder::new()
            .name("rhyven-icon".into())
            .spawn(move || run_worker(job_receiver, result_sender, worker_wake, worker_cancelled))
            .map_err(|error| format!("unable to start icon worker: {error}"))?;
        Ok(Self {
            jobs: Some(job_sender),
            results: Some(result_receiver),
            wake,
            cancelled,
            thread: Some(thread),
        })
    }

    pub fn fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }

    pub fn submit(&self, request: IconRequest) -> Admission {
        let Some(jobs) = &self.jobs else {
            return Admission::Closed;
        };
        admit(jobs, request)
    }

    pub fn drain(&self) -> Vec<DecodedIcon> {
        self.wake.drain();
        let mut results = Vec::new();
        let Some(receiver) = &self.results else {
            return results;
        };
        loop {
            match receiver.try_recv() {
                Ok(result) => results.push(result),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return results,
            }
        }
    }

    /// Stops admission, cancels work, closes result delivery, and joins after the owner event loop exits.
    pub fn shutdown(&mut self) {
        self.jobs = None;
        self.cancelled.store(true, Ordering::Release);
        self.results = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for IconWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn admit(sender: &SyncSender<IconRequest>, request: IconRequest) -> Admission {
    match sender.try_send(request) {
        Ok(()) => Admission::Accepted,
        Err(TrySendError::Full(_)) => Admission::Full,
        Err(TrySendError::Disconnected(_)) => Admission::Closed,
    }
}

fn run_worker(
    jobs: Receiver<IconRequest>,
    results: SyncSender<DecodedIcon>,
    wake: Arc<WakeChannel>,
    cancelled: Arc<AtomicBool>,
) {
    // Asked once, outside the loop: the level cannot change while this thread runs, and a
    // question per icon would be a question per icon for an answer that never moves.
    let narrating = crate::platform::log::debug_enabled();
    let mut app_icons = None;
    while let Ok(request) = jobs.recv() {
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        let (resolved, pixels) = resolve_key(&request.key, &mut app_icons, &cancelled);
        if narrating {
            report_icon_diagnostic(&request.key, &resolved, &pixels);
        }
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        if publish_result(&results, DecodedIcon { request, pixels }, &cancelled) {
            wake.signal();
        }
    }
}

/// Resolves and decodes a key, honouring the sender before the application desktop entry.
///
/// The directory wins when it has the file: an application that says where its icon lives is
/// more specific than a theme that happens to define the same name. An absent, unresolved, or
/// undecodable sender icon then falls back to the exact desktop file's own `Icon` value.
/// Only after both fail does a notification need the index of unique application names.
fn resolve_key(
    key: &IconBitmapKey,
    app_icons: &mut Option<apps::AppNameIcons>,
    cancelled: &AtomicBool,
) -> (Option<PathBuf>, Result<IconPixels, String>) {
    let desktop_icon = apps::icon_for_desktop_entry(&key.desktop_entry);
    let size = i32::try_from(key.width).unwrap_or(i32::MAX);
    resolve_key_with(
        key,
        desktop_icon.as_deref(),
        || {
            app_icons
                .get_or_insert_with(|| {
                    apps::AppNameIcons::load(|| cancelled.load(Ordering::Acquire))
                })
                .lookup(&key.fallback_app_name)
        },
        |name, sender_owned| {
            if sender_owned
                && !key.theme_dir.is_empty()
                && let Some(path) = resolve_in_dir(Path::new(&key.theme_dir), name)
            {
                return Ok(Some(path));
            }
            // Only the asked-for icon has a generic one; an application's is its own.
            if sender_owned && !key.generic_icon_name.is_empty() {
                return resolve_first(&[name, &key.generic_icon_name], size);
            }
            resolve(name, size)
        },
        |name, path| crate::platform::icon::alternatives(name, size, path),
        decode,
    )
}

fn resolve_key_with<'a>(
    key: &IconBitmapKey,
    desktop_icon: Option<&str>,
    by_name: impl FnOnce() -> Option<&'a str>,
    mut resolve_icon: impl FnMut(&str, bool) -> Result<Option<PathBuf>, String>,
    mut alternatives: impl FnMut(&str, &Path) -> Vec<PathBuf>,
    mut decode_icon: impl FnMut(&Path, u32, u32) -> Result<IconPixels, String>,
) -> (Option<PathBuf>, Result<IconPixels, String>) {
    let candidates = [
        (!key.icon_name.is_empty()).then_some((key.icon_name.as_str(), true)),
        // Again on its own, for a particular icon that is there and will not decode.
        (!key.generic_icon_name.is_empty()).then_some((key.generic_icon_name.as_str(), false)),
        desktop_icon
            .filter(|name| !name.is_empty() && *name != key.icon_name.as_str())
            .map(|name| (name, false)),
    ];
    let fallback = std::iter::once_with(|| {
        if key.fallback_app_name.trim().is_empty() {
            return None;
        }
        by_name()
            .filter(|name| *name != key.icon_name && Some(*name) != desktop_icon)
            .map(|name| (name, false))
    });
    let mut last_path = None;
    let mut last_error = None;
    for (name, sender_owned) in candidates.into_iter().chain(fallback).flatten() {
        match resolve_icon(name, sender_owned) {
            Ok(Some(path)) => match decode_icon(&path, key.width, key.height) {
                Ok(pixels) => return (Some(path), Ok(pixels)),
                Err(error) => {
                    for alternative in alternatives(name, &path) {
                        if let Ok(pixels) = decode_icon(&alternative, key.width, key.height) {
                            return (Some(alternative), Ok(pixels));
                        }
                    }
                    last_path = Some(path);
                    last_error = Some(error);
                }
            },
            Ok(None) => {
                last_path = None;
                last_error = Some(format!("icon lookup returned no local file for {name}"));
            }
            Err(error) => {
                last_path = None;
                last_error = Some(format!("icon lookup failed for {name}: {error}"));
            }
        }
    }
    (
        last_path,
        Err(last_error.unwrap_or_else(|| "icon lookup returned no local file".into())),
    )
}

fn report_icon_diagnostic(
    key: &IconBitmapKey,
    resolved: &Option<PathBuf>,
    pixels: &Result<IconPixels, String>,
) {
    let (path, extension) = match resolved {
        Some(path) => (
            path.canonicalize()
                .map(|path| format!("{path:?}"))
                .unwrap_or_else(|error| format!("error:{error}")),
            path.extension()
                .and_then(|extension| extension.to_str())
                .unwrap_or("none"),
        ),
        None => ("no-result".into(), "none"),
    };
    let decoded = match pixels {
        Ok(pixels) => format!("{}x{}", pixels.width, pixels.height),
        Err(_) => "no-result".into(),
    };
    let error = match pixels {
        Ok(_) => "none",
        Err(error) => error,
    };
    crate::platform::log::line(
        crate::platform::log::Level::Debug,
        "icon.resolve",
        &format!(
            "desktop_entry={:?} requested={}x{} icon_name={:?} canonical_path={path} \
             source_extension={extension:?} decoded={decoded} error={error:?}",
            key.desktop_entry, key.width, key.height, key.icon_name,
        ),
    );
}

fn publish_result(
    results: &SyncSender<DecodedIcon>,
    result: DecodedIcon,
    cancelled: &AtomicBool,
) -> bool {
    !cancelled.load(Ordering::Acquire) && results.send(result).is_ok()
}

pub fn result_is_current(request: &IconRequest, generation: u64) -> bool {
    request.generation == generation
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    fn request(generation: u64) -> IconRequest {
        IconRequest {
            key: IconBitmapKey {
                desktop_entry: "org.example.App.desktop".into(),
                icon_name: "example".into(),
                generic_icon_name: String::new(),
                fallback_app_name: "Example".into(),
                theme_dir: String::new(),
                width: 48,
                height: 48,
            },
            generation,
        }
    }

    fn failed_result(generation: u64) -> DecodedIcon {
        DecodedIcon {
            request: request(generation),
            pixels: Err("decode failed".into()),
        }
    }

    fn pixels() -> IconPixels {
        IconPixels {
            width: 1,
            height: 1,
            pixels: vec![255; 4],
        }
    }

    #[test]
    fn bitmap_key_is_stable_across_request_generations() {
        assert_eq!(request(1).key, request(2).key);
        let mut resized = request(1).key;
        resized.width = 96;
        assert_ne!(request(1).key, resized);

        let mut another_application = request(1).key;
        another_application.desktop_entry = "org.example.Other.desktop".into();
        assert_ne!(request(1).key, another_application);
    }

    #[test]
    fn empty_sender_icon_uses_the_desktop_entry_icon() {
        let mut key = request(1).key;
        key.icon_name.clear();
        let mut resolved = Vec::new();

        let (path, result) = resolve_key_with(
            &key,
            Some("desktop-icon"),
            || panic!("the desktop ID wins without scanning applications"),
            |name, sender_owned| {
                resolved.push((name.to_owned(), sender_owned));
                Ok(Some(PathBuf::from(name)))
            },
            |_, _| Vec::new(),
            |_, _, _| Ok(pixels()),
        );

        assert_eq!(path, Some(PathBuf::from("desktop-icon")));
        assert!(result.is_ok());
        assert_eq!(resolved, [("desktop-icon".into(), false)]);
    }

    #[test]
    fn failed_sender_icon_uses_the_desktop_entry_icon() {
        let key = request(1).key;
        let mut decoded = Vec::new();

        let (path, result) = resolve_key_with(
            &key,
            Some("desktop-icon"),
            || panic!("the desktop ID wins without scanning applications"),
            |name, _| Ok(Some(PathBuf::from(name))),
            |_, _| Vec::new(),
            |path, _, _| {
                decoded.push(path.to_path_buf());
                if path == Path::new("example") {
                    Err("sender icon is undecodable".into())
                } else {
                    Ok(pixels())
                }
            },
        );

        assert_eq!(path, Some(PathBuf::from("desktop-icon")));
        assert!(result.is_ok());
        assert_eq!(
            decoded,
            [PathBuf::from("example"), PathBuf::from("desktop-icon")]
        );
    }

    #[test]
    fn unreadable_theme_copy_tries_same_name_before_desktop_fallback() {
        let key = request(1).key;
        let (path, result) = resolve_key_with(
            &key,
            Some("other-icon"),
            || panic!("the inherited icon wins without scanning applications"),
            |name, _| {
                assert_eq!(name, key.icon_name);
                Ok(Some(PathBuf::from("preferred")))
            },
            |_, _| vec!["also-broken".into(), "inherited".into()],
            |path, _, _| {
                if path == Path::new("inherited") {
                    Ok(pixels())
                } else {
                    Err("bad image".into())
                }
            },
        );
        assert_eq!(path.as_deref(), Some(Path::new("inherited")));
        assert!(result.is_ok());
    }

    #[test]
    fn valid_sender_icon_wins_over_the_desktop_entry_icon() {
        let key = request(1).key;
        let mut resolved = Vec::new();

        let (path, result) = resolve_key_with(
            &key,
            Some("desktop-icon"),
            || panic!("the sender icon wins without scanning applications"),
            |name, sender_owned| {
                resolved.push((name.to_owned(), sender_owned));
                Ok(Some(PathBuf::from(name)))
            },
            |_, _| panic!("valid first choice must not search alternatives"),
            |_, _, _| Ok(pixels()),
        );

        assert_eq!(path, Some(PathBuf::from("example")));
        assert!(result.is_ok());
        assert_eq!(resolved, [("example".into(), true)]);
    }

    #[test]
    fn notification_name_is_the_last_resort_after_failed_icon_and_desktop_id() {
        let key = request(1).key;
        let mut attempts = Vec::new();
        let (path, result) = resolve_key_with(
            &key,
            Some("desktop-icon"),
            || Some("name-icon"),
            |name, sender_owned| {
                attempts.push((name.to_owned(), sender_owned));
                Ok(Some(PathBuf::from(name)))
            },
            |_, _| Vec::new(),
            |path, _, _| {
                if path == Path::new("name-icon") {
                    Ok(pixels())
                } else {
                    Err("unreadable".into())
                }
            },
        );
        assert_eq!(
            attempts,
            [
                ("example".into(), true),
                ("desktop-icon".into(), false),
                ("name-icon".into(), false)
            ]
        );
        assert_eq!(path.as_deref(), Some(Path::new("name-icon")));
        assert!(result.is_ok());
    }

    #[test]
    fn missing_sender_and_failed_desktop_icons_return_no_pixels() {
        let key = request(1).key;

        let (path, result) = resolve_key_with(
            &key,
            Some("desktop-icon"),
            || None,
            |name, _| {
                if name == "example" {
                    Ok(None)
                } else {
                    Ok(Some(PathBuf::from(name)))
                }
            },
            |_, _| Vec::new(),
            |_, _, _| Err("desktop icon is undecodable".into()),
        );

        assert_eq!(path, Some(PathBuf::from("desktop-icon")));
        assert!(result.is_err());
    }

    #[test]
    fn stale_results_are_rejected_after_cache_invalidation() {
        let current = request(2);
        assert!(result_is_current(&current, 2));
        assert!(!result_is_current(&request(1), 2));
    }

    #[test]
    fn full_admission_never_waits() {
        let (sender, _receiver) = mpsc::sync_channel(1);
        assert_eq!(admit(&sender, request(1)), Admission::Accepted);
        assert_eq!(admit(&sender, request(1)), Admission::Full);
    }

    #[test]
    fn full_result_queue_eventually_delivers_accepted_completion() {
        let (sender, receiver) = mpsc::sync_channel(1);
        sender.send(failed_result(1)).unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let (started_sender, started_receiver) = mpsc::channel();
        let (done_sender, done_receiver) = mpsc::channel();
        let publish_cancelled = Arc::clone(&cancelled);
        let thread = thread::spawn(move || {
            started_sender.send(()).unwrap();
            done_sender
                .send(publish_result(
                    &sender,
                    failed_result(2),
                    &publish_cancelled,
                ))
                .unwrap();
        });

        started_receiver
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        assert_eq!(receiver.recv().unwrap().request.generation, 1);
        assert!(done_receiver.recv_timeout(Duration::from_secs(1)).unwrap());
        assert_eq!(receiver.recv().unwrap().request.generation, 2);
        thread.join().unwrap();
    }

    #[test]
    fn shutdown_releases_worker_waiting_for_result_delivery() {
        let (jobs, _job_receiver) = mpsc::sync_channel(1);
        let (sender, receiver) = mpsc::sync_channel(1);
        sender.send(failed_result(1)).unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let (started_sender, started_receiver) = mpsc::channel();
        let (done_sender, done_receiver) = mpsc::channel();
        let publish_cancelled = Arc::clone(&cancelled);
        let thread = thread::spawn(move || {
            started_sender.send(()).unwrap();
            done_sender
                .send(publish_result(
                    &sender,
                    failed_result(2),
                    &publish_cancelled,
                ))
                .unwrap();
        });

        started_receiver
            .recv_timeout(Duration::from_secs(1))
            .unwrap();

        let mut worker = IconWorker {
            jobs: Some(jobs),
            results: Some(receiver),
            wake: Arc::new(WakeChannel::new().expect("wake channel")),
            cancelled,
            thread: Some(thread),
        };
        worker.shutdown();
        assert!(!done_receiver.recv_timeout(Duration::from_secs(1)).unwrap());
    }
}
