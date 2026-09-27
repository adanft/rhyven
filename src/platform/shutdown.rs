//! Resident signal handling and process-scoped final teardown deadlines.
//! No signal masks are changed: exec children regain default caught-signal dispositions.

use super::glib_context::GlibContext;
use std::cell::Cell;
use std::ffi::{c_int, c_uint, c_void};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::time::Instant;

unsafe extern "C" {
    fn _exit(status: c_int) -> !;
    fn g_unix_signal_source_new(signal: c_int) -> *mut c_void;
    fn g_source_set_callback(
        source: *mut c_void,
        callback: Option<unsafe extern "C" fn(*mut c_void) -> c_int>,
        data: *mut c_void,
        notify: Option<unsafe extern "C" fn(*mut c_void)>,
    );
    fn g_source_attach(source: *mut c_void, context: *mut c_void) -> c_uint;
    fn g_source_destroy(source: *mut c_void);
    fn g_source_unref(source: *mut c_void);
}

/// Stops only this process when unknown native ownership makes further destruction unsafe.
pub(crate) fn exit_failed_teardown() -> ! {
    // SAFETY: native ownership is unknown; exit this process without running further destructors
    // or native atexit handlers. Never signal the compositor, session, or independent children.
    unsafe { _exit(70) }
}

/// Process-level containment for final teardown, not cancellation of a native call.
/// Create before starting workers, arm only after leaving the event loop, and keep alive
/// until every runtime field has dropped. No Wayland, GLib or worker state crosses threads.
#[derive(Clone)]
pub(crate) struct ExitDeadline {
    sender: SyncSender<Instant>,
    armed: Rc<Cell<bool>>,
}

impl ExitDeadline {
    /// Used when the caller already owns workers: failure to create containment must not fall
    /// through to the very destructors whose bounded completion cannot otherwise be guaranteed.
    pub(crate) fn new_or_exit() -> Self {
        Self::new().unwrap_or_else(|_| {
            // SAFETY: this is the same process-only failure boundary as an expired deadline.
            unsafe { _exit(70) }
        })
    }

    pub(crate) fn new() -> Result<Self, String> {
        let (sender, receiver) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("rhyven-exit-deadline".into())
            .spawn(move || {
                if deadline_expired(receiver) {
                    // SAFETY: exits this process only. Unlike exit(), _exit cannot block in
                    // native atexit handlers or stdio flushing. Never signal the session/group:
                    // launched applications and the independently owned lock must survive.
                    unsafe { _exit(70) };
                }
            })
            .map_err(|error| format!("unable to start shutdown deadline: {error}"))?;
        Ok(Self {
            sender,
            armed: Rc::new(Cell::new(false)),
        })
    }

    pub(crate) fn arm(&self, deadline: Instant) {
        if self.armed.replace(true) {
            return;
        }
        // There is exactly one arm, followed by channel disconnection on orderly completion.
        let _ = self.sender.try_send(deadline);
    }

    pub(crate) fn arm_teardown(&self) {
        self.arm(Instant::now() + std::time::Duration::from_secs(3));
    }
}

fn deadline_expired(receiver: Receiver<Instant>) -> bool {
    let Ok(deadline) = receiver.recv() else {
        return false;
    };
    matches!(
        receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())),
        Err(RecvTimeoutError::Timeout)
    )
}

pub(crate) struct Shutdown {
    sources: Vec<*mut c_void>,
    requested: Box<Cell<bool>>,
    context: GlibContext,
}

impl Shutdown {
    /// Install only in the resident entry point, before its services or workers start.
    /// GLib owns the async-signal-safe handler; our callback runs on the polling thread.
    pub(crate) fn new() -> Result<Self, String> {
        let mut owner = Self {
            sources: Vec::with_capacity(2),
            requested: Box::new(Cell::new(false)),
            context: GlibContext::new().ok_or("unable to create shutdown context")?,
        };
        for signal in [2, 15] {
            // Linux SIGINT and SIGTERM.
            // SAFETY: supported GLib UNIX signals; the source's owned reference is released below.
            let source = unsafe { g_unix_signal_source_new(signal) };
            if source.is_null() {
                return Err("unable to create shutdown signal source".into());
            }
            owner.sources.push(source);
            // SAFETY: the boxed cell has a stable address and outlives both sources. Only this
            // private context dispatches the callback, on its owner thread, never in the handler.
            unsafe {
                g_source_set_callback(
                    source,
                    Some(requested),
                    owner.requested.as_ref().as_ptr().cast(),
                    None,
                );
                if g_source_attach(source, owner.context.as_ptr()) == 0 {
                    return Err("unable to attach shutdown signal source".into());
                }
            }
        }
        Ok(owner)
    }

    pub(crate) fn context(&self) -> &GlibContext {
        &self.context
    }

    pub(crate) fn requested(&self) -> bool {
        self.requested.get()
    }
}

unsafe extern "C" fn requested(data: *mut c_void) -> c_int {
    // SAFETY: points into the live boxed Cell<bool>; dispatch and inspection share one thread.
    unsafe { data.cast::<bool>().write(true) };
    1 // Remain installed throughout teardown; repeated requests are idempotent.
}

impl Drop for Shutdown {
    fn drop(&mut self) {
        for source in self.sources.drain(..) {
            // SAFETY: each reference is owned here; destroy detaches before callback data drops.
            unsafe {
                g_source_destroy(source);
                g_source_unref(source);
            }
        }
    }
}

#[cfg(test)]
mod deadline_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn orderly_completion_disarms_even_an_elapsed_deadline() {
        let (sender, receiver) = mpsc::sync_channel(1);
        sender.send(Instant::now()).unwrap();
        drop(sender);
        assert!(!deadline_expired(receiver));
    }

    #[test]
    fn startup_failure_without_arming_does_not_force_exit() {
        let (sender, receiver) = mpsc::sync_channel(1);
        drop(sender);
        assert!(!deadline_expired(receiver));
    }

    #[test]
    fn an_elapsed_deadline_with_an_owner_still_alive_expires() {
        let (sender, receiver) = mpsc::sync_channel(1);
        sender.send(Instant::now()).unwrap();
        assert!(deadline_expired(receiver));
    }

    #[test]
    fn repeated_arming_cannot_reset_or_disarm_the_budget() {
        let (sender, receiver) = mpsc::sync_channel(2);
        let owner = ExitDeadline {
            sender,
            armed: Rc::new(Cell::new(false)),
        };
        let first = Instant::now();
        owner.arm(first);
        owner.clone().arm(first + Duration::from_secs(60));
        assert_eq!(receiver.try_recv().unwrap(), first);
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn dropping_the_runtime_copy_keeps_final_entrypoint_cleanup_contained() {
        let (sender, receiver) = mpsc::sync_channel(1);
        let owner = ExitDeadline {
            sender,
            armed: Rc::new(Cell::new(false)),
        };
        let runtime = owner.clone();
        runtime.arm(Instant::now());
        drop(runtime);
        assert!(deadline_expired(receiver));
    }

    #[test]
    fn blocked_teardown_exits_only_the_fixture_process() {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "platform::shutdown::deadline_tests::blocked_teardown_fixture",
                "--nocapture",
            ])
            .env("RHYVEN_EXIT_DEADLINE_FIXTURE", "1");
        let status = crate::platform::process::status_until(
            command,
            Instant::now() + Duration::from_secs(5),
        )
        .unwrap()
        .expect("shutdown containment did not exit");
        assert_eq!(status.code(), Some(70));
    }

    #[test]
    fn blocked_teardown_fixture() {
        if std::env::var_os("RHYVEN_EXIT_DEADLINE_FIXTURE").is_none() {
            return;
        }
        let deadline = ExitDeadline::new().unwrap();
        deadline.arm(Instant::now());
        let (_release, blocked) = mpsc::sync_channel::<()>(1);
        // Models an uncancellable save/decode or worker join without hanging the test runner.
        let _ = blocked.recv();
        panic!("fixture teardown unexpectedly returned");
    }
}
