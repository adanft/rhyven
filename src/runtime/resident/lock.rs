//! Starting the lock screen, and knowing when it is up.
//!
//! The resident service cannot *be* the lock screen. `rhyven lock` forks its password checker
//! before it connects to anything, because a fork of a process that already holds a display, a
//! GPU context and several worker threads inherits half of each — and this runtime holds all of
//! them by the time anybody asks for a lock. So what happens here is narrow: start that process,
//! notice when it ends, and in the one case that has a deadline, wait to hear that the screen is
//! actually covered.
//!
//! That last part is why this is a type rather than a function call. When the machine is going to
//! sleep, logind is holding off on this shell's word, and the display goes down the moment the
//! hold is released. Releasing it when the child was *spawned* would put the desktop on screen as
//! the machine suspends and again as it wakes. So the child is given a pipe and says one byte on
//! it once the compositor has confirmed the session is locked — with a deadline behind it,
//! because a lock that never answers must cost the machine a bounded wait rather than the ability
//! to sleep at all.

use std::ffi::OsString;
use std::io::Read;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::time::Duration;

use crate::platform::process::{DirectCommand, READY_FD, RunningProcess};

/// How long sleep waits on a lock screen that has not said it is up.
///
/// Long enough for a cold start with a wallpaper to decode, short enough that a lock which will
/// never answer does not become a machine that will not suspend. logind caps the delay itself;
/// this is the shell staying well inside that cap rather than testing it.
const READY_DEADLINE: Duration = Duration::from_secs(4);

/// Why a lock is being started, which decides whether anything waits on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LockReason {
    /// Somebody asked: the power menu's button, `loginctl lock-session`, an idle daemon.
    Asked,
    /// The machine is going to sleep and is waiting on this.
    BeforeSleep,
}

/// What the runtime should do about a request to lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LockDecision {
    Spawn,
    /// A lock is already up. Nothing to add, and a second process would only race the first for
    /// the same guard file to no purpose.
    AlreadyRunning,
}

/// Whether a request to lock should start a process.
///
/// Split from the spawning because it is the only judgement here and the rest is plumbing. A lock
/// already running answers every reason to start one: the screen is the screen, and a suspend
/// arriving while the user was already at the password prompt needs nothing further done to it.
pub(super) fn decide(running: bool) -> LockDecision {
    if running {
        LockDecision::AlreadyRunning
    } else {
        LockDecision::Spawn
    }
}

/// Why a readiness wait ended.
///
/// Three endings, and they are not the same news even though all three release the hold on sleep.
/// Only the first means a screen is covered; reporting the other two as if it did would put a
/// reassuring line in the log for the two cases most worth finding later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WaitEnd {
    /// The lock screen said it is up. The compositor confirmed the session is locked before it
    /// spoke, so this is the real thing.
    Covered,
    /// The pipe closed without a word: the lock screen is gone and nothing is covering anything.
    Gone,
    /// Neither happened in time. The machine is let go anyway — see [`READY_DEADLINE`].
    Expired,
}

/// How long is left of a readiness wait, or `None` when the wait is over.
///
/// Over means the deadline passed. Releasing the hold then is deliberate: a machine that cannot
/// sleep is a worse failure than a suspend that beat the lock screen by a frame.
fn remaining(started: Duration, now: Duration) -> Option<Duration> {
    let waited = now.saturating_sub(started);
    (waited < READY_DEADLINE).then(|| READY_DEADLINE - waited)
}

/// When a wait begins, which is only for the reason that has something waiting on it.
fn ready_start(reason: LockReason, now: Duration) -> Option<Duration> {
    match reason {
        LockReason::Asked => None,
        LockReason::BeforeSleep => Some(now),
    }
}

/// What a suspend should do about a lock screen that was already started for another reason.
///
/// A screen known to be covered lets the machine go at once; one still on its way is worth
/// waiting for; one whose pipe has closed without a word is never going to answer, and holding
/// sleep off for its deadline would be waiting on a process that already gave up.
fn hold_for_existing(covered: bool, can_still_answer: bool) -> Option<WaitEnd> {
    match (covered, can_still_answer) {
        (true, _) => Some(WaitEnd::Covered),
        (false, true) => None,
        (false, false) => Some(WaitEnd::Gone),
    }
}

/// What the session's locked hint should say once a lock screen has ended.
///
/// Under `ext-session-lock-v1` a compositor keeps the session locked when the lock client
/// disappears without unlocking, so the screen a failed lock leaves behind is still covered —
/// just with nothing on it to type into. Telling logind the session is open then is a lie the
/// rest of the system acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AfterLock {
    /// The session is open: either the password was accepted, or nothing was ever covered.
    Opened,
    /// The screen is still covered and there is no prompt on it. Only a TTY gets back in.
    Stranded,
}

/// Which of the two a lock screen's ending was.
///
/// Deliberately not a respawn: a lock screen that failed once is likely to fail again, and a
/// crash loop in front of a covered screen is worse than a covered screen, because each attempt
/// takes the compositor's fallback away and gives it back.
pub(super) fn after_lock(unlocked: bool, covered: bool) -> AfterLock {
    match (unlocked, covered) {
        (true, _) => AfterLock::Opened,
        (false, true) => AfterLock::Stranded,
        (false, false) => AfterLock::Opened,
    }
}

/// A lock screen this process started.
pub(super) struct LockChild {
    process: RunningProcess,
    /// The read end of the child's readiness pipe, until it has said its piece. Dropped once it
    /// speaks or closes, because there is nothing further it can ever say.
    ready: Option<OwnedFd>,
    /// When the wait began, on the runtime's own monotonic clock.
    waiting_since: Option<Duration>,
    /// Whether this child has reported the screen covered.
    ///
    /// Remembered rather than inferred, because a suspend arriving after a lock that came up
    /// minutes ago must let the machine go at once — the pipe it would otherwise wait on said
    /// everything it had to say back then.
    covered: bool,
    /// Whether the session has been told about it yet, so the telling happens once.
    announced: bool,
}

impl LockChild {
    /// Starts `rhyven lock`, always giving it a way to report that the screen is covered.
    ///
    /// Every child gets the pipe, whatever it was started for. A lock the user asked for is
    /// exactly the lock a suspend arriving a second later has to wait on, and a child spawned
    /// without one could never be asked. The cost is a descriptor.
    ///
    /// The program is this executable itself rather than a name to resolve: the lock screen is
    /// this shell, and going through `PATH` would let the environment decide what covers the
    /// screen.
    ///
    /// Reached through `/proc/self/exe` rather than `current_exe()`. That call reads the same
    /// link, but as a *path* — and once an upgrade has replaced the file on disk the path reads
    /// `rhyven (deleted)` and nothing can be started from it. Every lock then failed until the
    /// shell was restarted, and the one before a suspend released the inhibitor on its way out,
    /// so the machine slept with nothing covering it. Executing the link directly reaches the
    /// binary this process is still running, whatever the directory says now — which is also the
    /// version whose readiness protocol this side speaks.
    pub(super) fn spawn(reason: LockReason, now: Duration) -> Result<Self, String> {
        let program = PathBuf::from("/proc/self/exe");
        let command = DirectCommand::direct(
            program,
            vec![
                OsString::from("lock"),
                OsString::from("--ready-fd"),
                OsString::from(READY_FD.to_string()),
            ],
        );
        let (process, pipe) = crate::platform::process::spawn_tracked_reporting_ready(command)
            .map_err(|error| format!("unable to start the lock screen: {error}"))?;
        Ok(Self {
            process,
            ready: Some(pipe),
            waiting_since: ready_start(reason, now),
            covered: false,
            announced: false,
        })
    }

    /// Begins waiting on a lock that is already up, or says why there is nothing to wait for.
    ///
    /// `None` means the wait has begun and [`Self::settle_wait`] will end it. Anything else is an
    /// answer already: the hold on sleep should be released now.
    pub(super) fn begin_wait(&mut self, now: Duration) -> Option<WaitEnd> {
        let end = hold_for_existing(self.covered, self.ready.is_some());
        if end.is_none() {
            self.waiting_since = Some(now);
        }
        end
    }

    /// The descriptor to poll while a readiness answer is still owed.
    pub(super) fn ready_fd(&self) -> Option<RawFd> {
        self.ready.as_ref().map(AsRawFd::as_raw_fd)
    }

    /// Whether something is still waiting to hear that the screen is covered.
    pub(super) fn waiting(&self) -> bool {
        self.waiting_since.is_some()
    }

    /// Whether this lock screen ever reported the screen covered.
    pub(super) fn covered(&self) -> bool {
        self.covered
    }

    /// True once, the first turn on which this child has said the screen is covered.
    ///
    /// What the session's locked hint is driven by. Spawning a process is not a covered screen —
    /// it may be refused, or die on the way up — and telling logind otherwise makes every other
    /// part of the session act on a lock that is not there. The compositor's `locked` is the only
    /// thing that means it, and the pipe is how that arrives here.
    pub(super) fn newly_covered(&mut self) -> bool {
        let announce = self.covered && !self.announced;
        self.announced = self.announced || self.covered;
        announce
    }

    /// How long the current wait has left, for the poll timeout to sleep no further than.
    pub(super) fn wait_remaining(&self, now: Duration) -> Option<Duration> {
        self.waiting_since
            .and_then(|started| remaining(started, now))
    }

    /// Listens for the child's word, and ends the wait if there was one and it is over.
    ///
    /// The pipe is read every turn whether or not anything is waiting: what it says is worth
    /// remembering for a suspend that has not arrived yet. `None` while there is still something
    /// to wait for. The byte itself is discarded — its content is not the message, its arrival
    /// is — but the *difference* between a byte and an end-of-file is kept, because one of them
    /// means the screen is covered and the other means the lock screen died on its way up.
    pub(super) fn settle_wait(&mut self, now: Duration) -> Option<WaitEnd> {
        let heard = self.read_end();
        if let Some(end) = heard {
            // Said and done: a pipe that has spoken or closed has nothing further to report.
            self.ready = None;
            self.covered = end == WaitEnd::Covered;
        }
        let started = self.waiting_since?;
        let end = heard.or_else(|| {
            remaining(started, now)
                .is_none()
                .then_some(WaitEnd::Expired)
        })?;
        self.waiting_since = None;
        Some(end)
    }

    /// What the readiness pipe has to say, if anything yet.
    fn read_end(&self) -> Option<WaitEnd> {
        // A pipe already spent says nothing further; whether that leaves a wait running to its
        // deadline is settled by the caller, which knows what it heard the first time.
        let pipe = self.ready.as_ref()?;
        let mut byte = [0_u8; 1];
        // SAFETY: the borrowed file is kept from being dropped, so ownership of the descriptor
        // stays with `self.ready` and the pipe is not closed under the poll set that holds it.
        let mut file = std::mem::ManuallyDrop::new(unsafe {
            use std::os::fd::FromRawFd;
            std::fs::File::from_raw_fd(pipe.as_raw_fd())
        });
        match file.read(&mut byte) {
            // End-of-file: the child's write end closed and nothing was ever written through it.
            Ok(0) => Some(WaitEnd::Gone),
            // Anything at all arrived, which is the whole message. The buffer is one byte, so
            // this is the only other reading a healthy pipe can give.
            Ok(_) => Some(WaitEnd::Covered),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                ) =>
            {
                None
            }
            // A pipe that cannot be read is not a pipe worth holding the machine awake for.
            Err(_) => Some(WaitEnd::Gone),
        }
    }

    /// Whether the lock screen has ended, and whether it ended cleanly.
    ///
    /// `None` while it is still up. A child that cannot be waited on at all is reported as ended
    /// and unsuccessful: there is nothing left to wait for, and treating it as still running
    /// would leave this runtime believing a screen is covered that is not.
    pub(super) fn finished(&mut self) -> Option<bool> {
        match self.process.try_wait() {
            Ok(None) => None,
            Ok(Some(status)) => Some(status.success()),
            Err(_) => Some(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hint may only be cleared for a session that is actually open. A lock screen that
    /// died with the screen covered leaves it covered, and saying otherwise sends the rest of
    /// the session off on a desktop nobody can reach.
    #[test]
    fn only_a_session_that_is_really_open_is_reported_open() {
        assert_eq!(after_lock(true, true), AfterLock::Opened);
        // Never covered anything, so there is nothing to strand: this is a lock that failed on
        // its way up, and the desktop was in view the whole time.
        assert_eq!(after_lock(false, false), AfterLock::Opened);
        assert_eq!(after_lock(false, true), AfterLock::Stranded);
    }

    #[test]
    fn a_second_request_while_a_lock_is_up_starts_nothing() {
        assert_eq!(decide(false), LockDecision::Spawn);
        assert_eq!(decide(true), LockDecision::AlreadyRunning);
    }

    #[test]
    fn the_session_is_told_the_screen_is_covered_once_and_only_when_it_is() {
        // What the locked hint is driven by. A spawned process is not a covered screen, and the
        // hint is the thing the rest of the session acts on — so nothing is announced until the
        // compositor's own word has come back through the pipe, and then exactly once.
        let Ok(shell) = which_sh() else {
            panic!("a POSIX shell is needed to stand in for the lock screen");
        };
        let command = DirectCommand::direct(
            shell,
            vec![
                OsString::from("-c"),
                OsString::from("printf '\\n' >&3"),
                OsString::from("rhyven-hint-test"),
            ],
        );
        let (process, pipe) = crate::platform::process::spawn_tracked_reporting_ready(command)
            .expect("the stand-in child should start");
        // No wait: this is the `Asked` shape, the one whose hint used to be set at spawn.
        let mut child = LockChild {
            process,
            ready: Some(pipe),
            waiting_since: None,
            covered: false,
            announced: false,
        };

        assert!(
            !child.newly_covered(),
            "a child that has said nothing is not a covered screen"
        );

        // Read the pipe the way the runtime does, which is what sets `covered`.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !child.covered() && std::time::Instant::now() < deadline {
            let _ = child.settle_wait(Duration::ZERO);
        }
        assert!(child.covered(), "the word arrived");

        assert!(child.newly_covered(), "the first turn after it announces");
        assert!(
            !child.newly_covered(),
            "and no turn after that says it again"
        );
    }

    #[test]
    fn only_a_lock_the_machine_is_waiting_on_is_waited_for() {
        assert_eq!(ready_start(LockReason::Asked, Duration::from_secs(9)), None);
        assert_eq!(
            ready_start(LockReason::BeforeSleep, Duration::from_secs(9)),
            Some(Duration::from_secs(9))
        );
    }

    #[test]
    fn a_wait_shortens_as_it_runs_and_ends_at_the_deadline() {
        let started = Duration::from_secs(10);
        assert_eq!(remaining(started, started), Some(READY_DEADLINE));
        assert_eq!(
            remaining(started, started + Duration::from_secs(1)),
            Some(READY_DEADLINE - Duration::from_secs(1))
        );
        // Exactly at the deadline is over rather than almost over, so the loop is not left one
        // more turn to come back around to a zero-length wait.
        assert_eq!(remaining(started, started + READY_DEADLINE), None);
        assert_eq!(
            remaining(started, started + READY_DEADLINE + Duration::from_secs(60)),
            None
        );
    }

    #[test]
    fn a_clock_reading_from_before_the_wait_does_not_extend_it() {
        // `saturating_sub` rather than a subtraction. The runtime's clock is monotonic, so this
        // is a guard against arithmetic rather than against time, and the cost of getting it
        // wrong is a machine that will not suspend.
        let started = Duration::from_secs(10);
        assert_eq!(remaining(started, Duration::ZERO), Some(READY_DEADLINE));
    }

    /// The real child, told to report, and heard from.
    ///
    /// Not the lock screen: this test has no compositor and must not try to cover anything. It
    /// runs the smallest program that will write a newline to descriptor three and exit, which is
    /// the whole of the contract the lock screen keeps on the other side of that pipe.
    #[test]
    fn a_child_that_reports_ends_the_wait_before_the_deadline() {
        let Ok(shell) = which_sh() else {
            panic!("a POSIX shell is needed to stand in for the lock screen");
        };
        let command = DirectCommand::direct(
            shell,
            vec![
                OsString::from("-c"),
                OsString::from("printf '\\n' >&3"),
                OsString::from("rhyven-ready-test"),
            ],
        );
        let (process, pipe) = crate::platform::process::spawn_tracked_reporting_ready(command)
            .expect("the stand-in child should start");
        let mut child = LockChild {
            process,
            ready: Some(pipe),
            waiting_since: Some(Duration::ZERO),
            covered: false,
            announced: false,
        };
        assert!(child.waiting());
        // Well inside the deadline, so anything this observes is the pipe rather than the clock.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let end = loop {
            if let Some(end) = child.settle_wait(Duration::ZERO) {
                break end;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the child's newline never arrived"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        // Covered rather than Gone: the child wrote before it exited, so the byte must be read
        // ahead of the end-of-file that follows it.
        assert_eq!(end, WaitEnd::Covered);
        assert!(!child.waiting());
        assert!(child.ready_fd().is_none());
    }

    /// A child that exits without a word ends the wait too, and says so differently.
    ///
    /// The failure this guards is a lock screen that dies on its way up — a missing compositor, a
    /// checker that could not be forked. Waiting out the whole deadline for it would hold the
    /// machine awake for a screen that is never coming.
    #[test]
    fn a_child_that_dies_without_speaking_ends_the_wait_as_gone() {
        let Ok(shell) = which_sh() else {
            panic!("a POSIX shell is needed to stand in for the lock screen");
        };
        let command = DirectCommand::direct(
            shell,
            vec![
                OsString::from("-c"),
                OsString::from("exit 1"),
                OsString::from("rhyven-ready-test"),
            ],
        );
        let (process, pipe) = crate::platform::process::spawn_tracked_reporting_ready(command)
            .expect("the stand-in child should start");
        let mut child = LockChild {
            process,
            ready: Some(pipe),
            waiting_since: Some(Duration::ZERO),
            covered: false,
            announced: false,
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let end = loop {
            if let Some(end) = child.settle_wait(Duration::ZERO) {
                break end;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the child's exit never closed the pipe"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(end, WaitEnd::Gone);
        assert!(!child.waiting());
    }

    fn which_sh() -> Result<std::path::PathBuf, ()> {
        let candidate = std::path::PathBuf::from("/bin/sh");
        if candidate.exists() {
            return Ok(candidate);
        }
        Err(())
    }
}
