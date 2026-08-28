//! A periodic timer whose descriptor may go bad without taking the session with it.
//!
//! The resident loop is driven by a handful of these: a clock that redraws a minute, a sampler
//! that reads the machine's counters, an expiry that closes notifications when they are due. Each
//! is a descriptor the loop polls on a cadence — and each used to end the whole shell when its
//! descriptor failed, which is the bar, the tray and every notification gone because a timer
//! could not be read.
//!
//! So the cadence is kept here rather than in the descriptor. Losing the descriptor costs
//! precision: the loop still knows when the work is next owed, bounds its poll by that, and does
//! the work on the turn it comes due. Getting one back is a bounded retry like any other service.

use crate::platform::retry::ServiceRetry;
use crate::platform::timer::TimerFd;
use std::os::fd::RawFd;
use std::time::Duration;

/// One periodic wakeup: the descriptor that provides it, the moment the work is next owed, and
/// the backoff that gets the descriptor back.
pub(crate) struct PacedTimer {
    timer: Option<TimerFd>,
    retry: ServiceRetry,
    /// When the work is next owed, on the loop's own monotonic clock.
    ///
    /// Kept whether or not a descriptor exists, because it is the cadence and not the file: it is
    /// what the poll falls back to while one is being recovered, and what says the work is due.
    due: Duration,
}

impl Default for PacedTimer {
    fn default() -> Self {
        Self {
            timer: None,
            retry: ServiceRetry::default(),
            // Owed immediately, so the first turn does the work and sets the real cadence.
            due: Duration::ZERO,
        }
    }
}

impl PacedTimer {
    /// The descriptor to poll, when there is one.
    pub(crate) fn fd(&self) -> Option<RawFd> {
        self.timer.as_ref().map(TimerFd::fd)
    }

    /// Opens a descriptor when there is none and the backoff allows another attempt.
    ///
    /// Reports whether an attempt failed, so the caller can say so once rather than this type
    /// carrying a logger. Nothing to report is the ordinary answer: no attempt was owed, or the
    /// one that ran worked.
    pub(crate) fn ensure(&mut self, now: Duration) -> Option<String> {
        if self.timer.is_some() || !self.retry.ready(now) {
            return None;
        }
        // Before the attempt, so a failure arms a fresh deadline rather than finding the expired
        // one already set and leaving this to be retried every turn.
        self.retry.cancel();
        let timer = match TimerFd::new() {
            Ok(timer) => timer,
            Err(error) => {
                self.retry.failed(now);
                return Some(error);
            }
        };
        // Pointed at the moment already recorded rather than left disarmed. The cadence outlived
        // the descriptor, so the descriptor joins it rather than restarting it — and a descriptor
        // that sits in the poll set without ever firing is worse than none, because `remaining`
        // then reports nothing for the poll to wait on either.
        let wait = self.due.saturating_sub(now).max(Duration::from_nanos(1));
        match timer.arm_after(wait) {
            Ok(()) => {
                self.timer = Some(timer);
                self.retry.healthy();
                None
            }
            Err(error) => {
                self.retry.failed(now);
                Some(error)
            }
        }
    }

    /// Points the descriptor at the next occurrence and records when that is.
    ///
    /// The moment is recorded either way. A period that could not be armed still has to be kept,
    /// because the poll below is what will honour it instead.
    pub(crate) fn arm(&mut self, now: Duration, period: Duration) -> Option<String> {
        self.due = now.saturating_add(period);
        let timer = self.timer.as_ref()?;
        match timer.arm_after(period.max(Duration::from_nanos(1))) {
            // Arming is the proof the descriptor works, and the only one there is. Opening it
            // says the kernel handed one out; a timer that opens and will not arm would otherwise
            // clear its own backoff on every attempt and retry at a flat second forever.
            Ok(()) => {
                self.retry.healthy();
                None
            }
            Err(error) => Some(self.lose(now, error)),
        }
    }

    /// Reads the descriptor, which is what clears it.
    ///
    /// One that cannot be cleared stays readable and would spin the loop, so it is given up here
    /// rather than polled again next turn.
    pub(crate) fn consume(&mut self, now: Duration) -> Option<String> {
        let timer = self.timer.as_ref()?;
        match timer.consume() {
            Ok(_) => None,
            Err(error) => Some(self.lose(now, error)),
        }
    }

    /// Gives up a descriptor that stopped working and schedules another attempt at one.
    pub(crate) fn lose(&mut self, now: Duration, error: String) -> String {
        self.timer = None;
        self.retry.failed(now);
        error
    }

    /// Whether the work is owed now. Asked on every turn, because with no descriptor to wake the
    /// loop this is the only thing that says so.
    pub(crate) fn is_due(&self, now: Duration) -> bool {
        now >= self.due
    }

    /// How long the poll may sleep before this timer needs the loop back.
    ///
    /// Nothing while a descriptor exists, because it is in the poll set and wakes the loop
    /// itself. Without one this is both halves: the moment the work comes due, and the moment
    /// the next attempt at a descriptor is allowed.
    pub(crate) fn remaining(&self, now: Duration) -> Option<Duration> {
        if self.timer.is_some() {
            return None;
        }
        let owed = self.due.saturating_sub(now);
        Some(
            self.retry
                .remaining(now)
                .map_or(owed, |attempt| owed.min(attempt)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The whole point: the cadence outlives the descriptor.
    #[test]
    fn losing_the_descriptor_keeps_the_cadence_and_hands_it_to_the_poll() {
        let mut timer = PacedTimer::default();
        assert!(timer.fd().is_none());
        assert!(timer.is_due(Duration::ZERO), "owed before the first arm");

        // With no descriptor, arming still records when the work is next owed.
        assert!(timer.arm(Duration::ZERO, Duration::from_secs(60)).is_none());
        assert!(!timer.is_due(Duration::from_secs(59)));
        assert!(timer.is_due(Duration::from_secs(60)));

        // And the poll is told to come back for it, rather than sleeping through the minute.
        assert_eq!(
            timer.remaining(Duration::ZERO),
            Some(Duration::from_secs(60))
        );
        assert_eq!(
            timer.remaining(Duration::from_secs(90)),
            Some(Duration::ZERO)
        );
    }

    /// A descriptor that joins an existing cadence has to be pointed at it.
    #[test]
    fn reopening_arms_the_descriptor_at_the_moment_already_recorded() {
        let mut timer = PacedTimer::default();
        // The cadence is set while there is no descriptor, which is what the prologue does.
        timer.arm(Duration::ZERO, Duration::from_secs(60));
        assert_eq!(
            timer.remaining(Duration::ZERO),
            Some(Duration::from_secs(60))
        );

        assert!(timer.ensure(Duration::from_secs(10)).is_none());

        // Now it is in the poll set, so it owes the poll nothing — which is only safe because it
        // was armed for the remaining fifty seconds rather than left to never fire.
        assert!(timer.fd().is_some());
        assert_eq!(timer.remaining(Duration::from_secs(10)), None);
        assert!(!timer.is_due(Duration::from_secs(59)));
        assert!(timer.is_due(Duration::from_secs(60)));
    }

    /// A descriptor that failed is not one to ask for again on the very next turn.
    #[test]
    fn a_lost_descriptor_is_retried_under_backoff_and_never_every_turn() {
        let mut timer = PacedTimer::default();
        let error = timer.lose(Duration::ZERO, "synthetic".into());
        assert_eq!(error, "synthetic");

        // Held: nothing reopens it while the wait stands.
        assert!(timer.ensure(Duration::from_millis(500)).is_none());
        assert!(timer.fd().is_none());

        // The poll is bounded by the sooner of the two things it is waiting for — here the
        // attempt, because the work is not owed for another minute.
        timer.arm(Duration::ZERO, Duration::from_secs(60));
        assert_eq!(
            timer.remaining(Duration::ZERO),
            Some(Duration::from_secs(1)),
            "the attempt comes before the work"
        );
    }

    /// With a descriptor in the poll set, nothing else needs to bound the sleep.
    #[test]
    fn a_working_descriptor_asks_nothing_of_the_poll() {
        let mut timer = PacedTimer::default();
        assert!(timer.ensure(Duration::ZERO).is_none());
        assert!(timer.fd().is_some(), "a descriptor is available here");

        assert!(timer.arm(Duration::ZERO, Duration::from_secs(1)).is_none());
        assert_eq!(timer.remaining(Duration::ZERO), None);

        // Reading it is what clears it, and a working one reports nothing to say.
        timer.arm(Duration::ZERO, Duration::from_nanos(1));
        assert!(timer.consume(Duration::ZERO).is_none());
    }
}
