//! Native authentication, never a privileged operation or a replacement for lock-screen PAM.

mod ffi;
mod native;

use super::{secret::Secret, wake::WakeChannel};
use crate::features::authentication::{
    Identity, Outcome, PromptId, Request, RequestId, SessionId, Text,
};
use std::os::fd::RawFd;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    mpsc::{self, Receiver, SyncSender},
};
use std::time::Duration;

pub(crate) enum Event {
    Request(Request),
    AttemptFailed {
        session: SessionId,
        response_submitted: bool,
    },
    Prompt {
        id: PromptId,
        text: Text,
        echo: bool,
    },
    Notice {
        session: SessionId,
        error: bool,
        text: Text,
    },
}

pub(crate) fn current_uid() -> u32 {
    // SAFETY: read-only libc credential query; no authentication or credential change.
    unsafe { ffi::getuid() }
}

/// Last-resort containment for the dedicated agent process, without C exit handlers that may
/// wait on a stuck native owner. Exit 70 means cleanup is not claimed to have completed.
pub(crate) fn lifecycle_timeout_exit() -> ! {
    // SAFETY: _exit terminates this process without accessing any Rust or foreign object.
    unsafe { ffi::_exit(70) }
}

#[cfg(test)]
pub(crate) struct TestAgent {
    pub agent: Agent,
    pub commands: Receiver<Command>,
    pub events: SyncSender<Event>,
    pub terminal: SyncSender<(RequestId, Outcome)>,
    pub enrichment: SyncSender<crate::features::authentication::enrichment::Enrichment>,
}

#[cfg(test)]
pub(crate) fn test_agent() -> TestAgent {
    let shared = Arc::new(Shared {
        wake: WakeChannel::new().unwrap(),
        input: WakeChannel::new().unwrap(),
        stop: AtomicBool::new(false),
        finished: AtomicBool::new(false),
        cancel: AtomicU64::new(0),
        acknowledged: AtomicU64::new(0),
        status: AtomicU8::new(Status::Ready as u8),
    });
    let (send, commands) = mpsc::sync_channel(1);
    let (events, receive) = mpsc::sync_channel(16);
    let (terminal, terminals) = mpsc::sync_channel(1);
    let (enrichment, extra) = mpsc::sync_channel(1);
    let (_, stopped) = mpsc::sync_channel(1);
    TestAgent {
        agent: Agent {
            shared,
            commands: send,
            events: receive,
            terminal: terminals,
            enrichment: extra,
            stopped,
        },
        commands,
        events,
        terminal,
        enrichment,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Status {
    Starting = 0,
    Ready = 1,
    Failed = 2,
    AuthorityLost = 3,
    Overloaded = 4,
    Stopped = 5,
}
impl Status {
    fn decode(value: u8) -> Self {
        match value {
            0 => Self::Starting,
            1 => Self::Ready,
            3 => Self::AuthorityLost,
            4 => Self::Overloaded,
            5 => Self::Stopped,
            _ => Self::Failed,
        }
    }
}

/// This channel carries no ordinary strings containing user responses.
pub(crate) enum Command {
    Select {
        session: SessionId,
        identity: Identity,
    },
    Respond {
        prompt: PromptId,
        response: Response,
    },
}

/// Narrow editing capability for both echo modes. Hidden contents never enter a scene.
pub(crate) struct Response {
    secret: Secret,
    echo: bool,
}
impl Response {
    /// Admit a complete XKB fragment without making an intermediate owned string.
    pub(crate) fn insert(&mut self, text: &str) -> bool {
        if text.len() > super::secret::PASSWORD_LIMIT.saturating_sub(self.secret.len())
            || text.chars().any(char::is_control)
        {
            return false;
        }
        for ch in text.chars() {
            self.push(ch);
        }
        true
    }
    pub(crate) fn new(echo: bool) -> Option<Self> {
        Secret::protected().map(|secret| Self { secret, echo })
    }
    pub(crate) fn push(&mut self, ch: char) -> bool {
        // Native response transport is line-framed. Refuse delimiters rather than changing them.
        !matches!(ch, '\0' | '\n' | '\r') && self.secret.push_char(ch)
    }
    pub(crate) fn backspace(&mut self) {
        self.secret.pop_char();
    }
    pub(crate) fn clear(&mut self) {
        self.secret.clear();
    }
    pub(crate) fn characters(&self) -> usize {
        self.secret
            .as_bytes()
            .iter()
            .filter(|b| **b & 0xc0 != 0x80)
            .count()
    }
    /// Only call for an echo-on prompt; do not retain this borrow in scene/history state.
    pub(crate) fn echo_text(&self) -> Option<&str> {
        // SAFETY: only valid char encodings are appended, and backspace removes whole characters.
        self.echo
            .then(|| unsafe { std::str::from_utf8_unchecked(self.secret.as_bytes()) })
    }
}

struct Shared {
    wake: WakeChannel,
    input: WakeChannel,
    stop: AtomicBool,
    finished: AtomicBool,
    cancel: AtomicU64,
    acknowledged: AtomicU64,
    status: AtomicU8,
}
impl Shared {
    fn status(&self, value: Status) {
        self.status.store(value as u8, Ordering::Release);
        self.wake.signal();
    }
}

struct OwnerExit<'a>(&'a Shared);
impl Drop for OwnerExit<'_> {
    fn drop(&mut self) {
        if !self.0.finished.load(Ordering::Acquire) {
            self.0.status(Status::Failed);
        }
    }
}

/// No foreign pointer crosses this boundary. Drop requests shutdown and never joins.
pub(crate) struct Agent {
    shared: Arc<Shared>,
    commands: SyncSender<Command>,
    events: Receiver<Event>,
    terminal: Receiver<(RequestId, Outcome)>,
    enrichment: Receiver<crate::features::authentication::enrichment::Enrichment>,
    stopped: Receiver<()>,
}

impl Agent {
    #[cfg(test)]
    pub(crate) fn cancelled_for_test(&self, id: RequestId) -> bool {
        self.shared.cancel.load(Ordering::Acquire) == id.0
    }
    #[cfg(test)]
    pub(crate) fn acknowledged_for_test(&self, id: RequestId) -> bool {
        self.shared.acknowledged.load(Ordering::Acquire) == id.0
    }
    /// Call in the dedicated `rhyven polkit` process after a clean-environment exec boundary.
    /// Refuses unsafe diagnostics rather than mutating environment after threads may exist.
    pub(crate) fn start() -> Result<Self, &'static str> {
        if unsafe_diagnostics() {
            return Err("authentication diagnostics environment is unsafe");
        }
        let shared = Arc::new(Shared {
            wake: WakeChannel::new().map_err(|_| "authentication wake unavailable")?,
            input: WakeChannel::new().map_err(|_| "authentication command wake unavailable")?,
            stop: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            cancel: AtomicU64::new(0),
            acknowledged: AtomicU64::new(0),
            status: AtomicU8::new(Status::Starting as u8),
        });
        let (commands, command_rx) = mpsc::sync_channel(1);
        let (event_tx, events) = mpsc::sync_channel(16);
        // One terminal slot is reserved, and no new request is admitted until it is acknowledged.
        let (terminal_tx, terminal) = mpsc::sync_channel(1);
        let (extra_tx, enrichment) = mpsc::sync_channel(1);
        let (done, stopped) = mpsc::sync_channel(1);
        let owner = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("rhyven-polkit".into())
            .spawn(move || {
                let _exit = OwnerExit(&owner);
                native::run(&owner, command_rx, event_tx, terminal_tx, extra_tx);
                owner.finished.store(true, Ordering::Release);
                let _ = done.send(());
            })
            .map_err(|_| "authentication thread unavailable")?;
        Ok(Self {
            shared,
            commands,
            events,
            terminal,
            enrichment,
            stopped,
        })
    }
    pub(crate) fn fd(&self) -> RawFd {
        self.shared.wake.as_raw_fd()
    }
    pub(crate) fn drain_wake(&self) {
        self.shared.wake.drain();
    }
    pub(crate) fn event(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }
    pub(crate) fn terminal(&self) -> Option<(RequestId, Outcome)> {
        self.terminal.try_recv().ok()
    }
    pub(crate) fn enrichment(
        &self,
    ) -> Option<crate::features::authentication::enrichment::Enrichment> {
        self.enrichment.try_recv().ok()
    }
    pub(crate) fn acknowledge(&self, request: RequestId) {
        self.shared.acknowledged.store(request.0, Ordering::Release);
        self.shared.input.signal();
    }
    /// Refusal returns ownership, including the protected response, without copying it.
    pub(crate) fn command(&self, command: Command) -> Result<(), Command> {
        self.commands
            .try_send(command)
            .map_err(|error| match error {
                mpsc::TrySendError::Full(command) | mpsc::TrySendError::Disconnected(command) => {
                    command
                }
            })?;
        self.shared.input.signal();
        Ok(())
    }
    pub(crate) fn cancel(&self, request: RequestId) {
        self.shared.cancel.store(request.0, Ordering::Release);
        self.shared.input.signal();
    }
    pub(crate) fn status(&self) -> Status {
        Status::decode(self.shared.status.load(Ordering::Acquire))
    }
    /// False means cleanup is still owned by the worker, not that native resources were freed.
    pub(crate) fn shutdown(&self, limit: Duration) -> bool {
        if self.shared.finished.load(Ordering::Acquire) {
            return true;
        }
        self.shared.stop.store(true, Ordering::Release);
        self.shared.input.signal();
        self.stopped.recv_timeout(limit).is_ok() || self.shared.finished.load(Ordering::Acquire)
    }
}
impl Drop for Agent {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.input.signal();
    }
}

/// The CLI uses child-command environment removal before exec, never late global mutation.
pub(crate) fn sanitize_command(command: &mut std::process::Command) {
    command
        .env_remove("POLKIT_DEBUG")
        .env_remove("G_DBUS_DEBUG");
}
fn unsafe_diagnostics() -> bool {
    std::env::var_os("POLKIT_DEBUG").is_some() || std::env::var_os("G_DBUS_DEBUG").is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn status_bytes_roundtrip_and_unknown_fail_closed() {
        for status in [
            Status::Starting,
            Status::Ready,
            Status::Failed,
            Status::AuthorityLost,
            Status::Overloaded,
            Status::Stopped,
        ] {
            assert_eq!(Status::decode(status as u8), status);
        }
        assert_eq!(Status::decode(255), Status::Failed);
    }
    #[test]
    fn an_unfinished_owner_exit_publishes_failure_without_claiming_cleanup() {
        let fixture = test_agent();
        {
            let _exit = OwnerExit(&fixture.agent.shared);
        }
        assert_eq!(fixture.agent.status(), Status::Failed);
        assert!(!fixture.agent.shared.finished.load(Ordering::Acquire));
    }

    #[test]
    fn hidden_response_has_no_echo_borrow_and_refuses_transport_delimiters() {
        let mut response = Response::new(false).expect("test needs one protected page");
        for ch in "é🔒".chars() {
            assert!(response.push(ch));
        }
        assert_eq!(response.characters(), 2);
        assert_eq!(response.echo_text(), None);
        for ch in ['\0', '\n', '\r'] {
            assert!(!response.push(ch));
        }
        response.backspace();
        assert_eq!(response.characters(), 1);
        let mut public = Response::new(true).unwrap();
        public.push('é');
        assert_eq!(public.echo_text(), Some("é"));
        public.clear();
        assert_eq!(public.echo_text(), Some(""));
    }

    #[test]
    fn sanitizer_changes_only_child_command_environment() {
        let mut command = std::process::Command::new("unused-test-executable");
        command
            .env("POLKIT_DEBUG", "1")
            .env("G_DBUS_DEBUG", "message");
        sanitize_command(&mut command);
        for key in ["POLKIT_DEBUG", "G_DBUS_DEBUG"] {
            assert!(
                command
                    .get_envs()
                    .any(|(name, value)| name == key && value.is_none())
            );
        }
        // The command is deliberately not spawned.
    }

    #[test]
    fn full_command_queue_cannot_hide_cancellation_or_shutdown_timeout() {
        let shared = Arc::new(Shared {
            wake: WakeChannel::new().unwrap(),
            input: WakeChannel::new().unwrap(),
            stop: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            cancel: AtomicU64::new(0),
            acknowledged: AtomicU64::new(0),
            status: AtomicU8::new(Status::Ready as u8),
        });
        let (commands, _command_rx) = mpsc::sync_channel(1);
        let (_event_tx, events) = mpsc::sync_channel(1);
        let (terminal_tx, terminal) = mpsc::sync_channel(1);
        let (_done, stopped) = mpsc::sync_channel(1);
        let agent = Agent {
            shared: Arc::clone(&shared),
            commands,
            events,
            terminal,
            enrichment: mpsc::sync_channel(1).1,
            stopped,
        };
        let session = SessionId {
            request: RequestId(1),
            generation: 1,
        };
        assert!(
            agent
                .command(Command::Select {
                    session,
                    identity: Identity(0)
                })
                .is_ok()
        );
        assert!(
            agent
                .command(Command::Select {
                    session,
                    identity: Identity(0)
                })
                .is_err()
        );
        agent.cancel(RequestId(1));
        assert_eq!(shared.cancel.load(Ordering::Acquire), 1);
        terminal_tx
            .try_send((RequestId(1), Outcome::Cancelled))
            .unwrap();
        assert_eq!(agent.terminal(), Some((RequestId(1), Outcome::Cancelled)));
        assert!(!agent.shutdown(Duration::ZERO));
        assert!(shared.stop.load(Ordering::Acquire));
        shared.finished.store(true, Ordering::Release);
        assert!(agent.shutdown(Duration::ZERO));
        assert!(agent.shutdown(Duration::ZERO));
        drop(agent);
        // Detached ownership is ordinary Rust ownership; no pointer into Agent is retained.
        assert!(shared.stop.load(Ordering::Acquire));
    }
}
