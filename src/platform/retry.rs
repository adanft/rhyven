//! Bounded recovery for a subsystem that failed and may come back.

use std::time::Duration;

/// How long recovery waits after a subsystem first fails.
const RETRY_INITIAL: Duration = Duration::from_secs(1);

/// The ceiling that wait grows to, so a machine that cannot spare a thread or a descriptor costs
/// one attempt every half minute rather than a steady stream of failing ones.
const RETRY_MAX: Duration = Duration::from_secs(30);

/// Capped exponential backoff with one outstanding attempt.
///
/// The failures this is for are the ones that pass: a descriptor ceiling reached while something
/// else was opening files, a spawn refused under memory pressure, a bus that went away and came
/// back. Left alone any of them strands its feature, because nothing else in the loop re-asks.
///
/// Deliberately not a policy for permanent failures. A subsystem that cannot work at all reaches
/// its ceiling and stays there, costing one attempt every [`RETRY_MAX`] rather than being retried
/// out of a loop turn.
pub(crate) struct ServiceRetry {
    deadline: Option<Duration>,
    delay: Duration,
}

impl Default for ServiceRetry {
    fn default() -> Self {
        Self {
            deadline: None,
            delay: RETRY_INITIAL,
        }
    }
}

impl ServiceRetry {
    /// Arms the next attempt. The first failure after a healthy period sets the deadline; further
    /// failures while one is already armed leave it alone, so the wait cannot be reset to zero by
    /// a burst of attempts.
    pub(crate) fn failed(&mut self, now: Duration) {
        if self.deadline.is_none() {
            self.deadline = Some(now.saturating_add(self.delay));
            self.delay = self.delay.saturating_mul(2).min(RETRY_MAX);
        }
    }

    /// Whether an armed attempt has come due. For recovery started by an event, which has nothing
    /// to do while nothing is owed.
    pub(crate) fn is_due(&self, now: Duration) -> bool {
        self.deadline.is_some_and(|deadline| now >= deadline)
    }

    /// Whether an attempt may run now: either nothing is owed, or what was owed has come due.
    ///
    /// The gate for recovery whose precondition is re-checked every loop turn rather than
    /// announced by one event — where "nothing owed" means "not yet tried", not "nothing to do".
    pub(crate) fn ready(&self, now: Duration) -> bool {
        self.deadline.is_none_or(|deadline| now >= deadline)
    }

    pub(crate) fn cancel(&mut self) {
        self.deadline = None;
    }

    /// Forgets the accumulated delay as well as the deadline, so a subsystem that recovered and
    /// later fails again begins its next recovery from one second rather than from the ceiling.
    pub(crate) fn healthy(&mut self) {
        *self = Self::default();
    }

    /// How long until the next attempt, for the poll timeout to sleep no further than.
    pub(crate) fn remaining(&self, now: Duration) -> Option<Duration> {
        self.deadline.map(|deadline| deadline.saturating_sub(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_backs_off_to_a_ceiling_and_starts_over_once_healthy() {
        let mut retry = ServiceRetry::default();
        assert!(!retry.is_due(Duration::ZERO));
        assert_eq!(retry.remaining(Duration::ZERO), None);

        // Failing again while an attempt is already armed must not push the deadline out, or a
        // burst of attempts would starve the retry it is waiting for.
        retry.failed(Duration::ZERO);
        retry.failed(Duration::from_millis(500));
        assert_eq!(
            retry.remaining(Duration::ZERO),
            Some(Duration::from_secs(1))
        );
        assert!(!retry.is_due(Duration::from_millis(999)));
        assert!(retry.is_due(Duration::from_secs(1)));

        let mut now = Duration::ZERO;
        for delay in [2, 4, 8, 16, 30, 30].map(Duration::from_secs) {
            retry.cancel();
            retry.failed(now);
            assert_eq!(retry.remaining(now), Some(delay));
            now += delay;
        }

        // A subsystem that recovered clears both the deadline and the accumulated delay, so a
        // later failure recovers in a second rather than inheriting the ceiling.
        retry.healthy();
        assert_eq!(retry.remaining(now), None);
        retry.failed(now);
        assert_eq!(retry.remaining(now), Some(RETRY_INITIAL));
    }

    /// The distinction the two gates draw, which is the whole reason both exist.
    #[test]
    fn nothing_owed_is_ready_to_attempt_but_is_not_a_due_attempt() {
        let mut retry = ServiceRetry::default();
        // Never tried: an every-turn caller may attempt, an event-driven one has nothing owed.
        assert!(retry.ready(Duration::ZERO));
        assert!(!retry.is_due(Duration::ZERO));

        retry.failed(Duration::ZERO);
        assert!(!retry.ready(Duration::from_millis(999)));
        assert!(retry.ready(Duration::from_secs(1)));
        assert!(retry.is_due(Duration::from_secs(1)));
    }
}
