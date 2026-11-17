//! Retry only a lost authority, after the old session has completely cleaned up.
//! No live Wayland/native objects or authentication input survive the backoff.
use std::time::Duration;

const MAX_RETRIES: u8 = 5;
const HEALTHY_PERIOD: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub(super) enum Failure {
    AuthorityLost { healthy_for: Duration },
    RegistrationFailed,
    Fatal(String),
}

impl Failure {
    pub(super) fn message(&self) -> &str {
        match self {
            Self::AuthorityLost { .. } => "authentication authority lost",
            Self::RegistrationFailed => {
                "authentication agent registration failed; another agent may already own the session"
            }
            Self::Fatal(message) => message,
        }
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Fatal(message)
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Self::Fatal(message.into())
    }
}

#[derive(Default)]
pub(super) struct Recovery {
    attempts: Option<u8>,
}

impl Recovery {
    /// Initial registration failure is not a retry license: another agent may own the
    /// session. Once authority loss is observed, allow five clean registrations with
    /// 1/2/4/8/16 second waits. Brief registrations cannot reset a crash-loop budget.
    pub(super) fn next_delay(&mut self, failure: &Failure) -> Option<Duration> {
        match failure {
            Failure::AuthorityLost { healthy_for } => {
                if self.attempts.is_none() || *healthy_for >= HEALTHY_PERIOD {
                    self.attempts = Some(0);
                }
            }
            Failure::RegistrationFailed => {}
            Failure::Fatal(_) => return None,
        }
        let attempts = self.attempts.as_mut()?;
        if *attempts >= MAX_RETRIES {
            return None;
        }
        let delay = Duration::from_secs(1 << *attempts);
        *attempts += 1;
        Some(delay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lost(healthy_for: Duration) -> Failure {
        Failure::AuthorityLost { healthy_for }
    }

    #[test]
    fn registration_failure_alone_never_competes_with_another_agent() {
        assert!(
            Recovery::default()
                .next_delay(&Failure::RegistrationFailed)
                .is_none()
        );
    }

    #[test]
    fn lost_authority_retries_with_backoff_and_stops_at_its_budget() {
        let mut recovery = Recovery::default();
        assert_eq!(
            recovery.next_delay(&lost(Duration::ZERO)),
            Some(Duration::from_secs(1))
        );
        for seconds in [2, 4, 8, 16] {
            assert_eq!(
                recovery.next_delay(&Failure::RegistrationFailed),
                Some(Duration::from_secs(seconds))
            );
        }
        for failure in [Failure::RegistrationFailed, lost(Duration::from_secs(59))] {
            assert!(recovery.next_delay(&failure).is_none());
        }
        assert_eq!(
            recovery.next_delay(&lost(HEALTHY_PERIOD)),
            Some(Duration::from_secs(1))
        );
    }

    #[test]
    fn cleanup_timeout_or_wayland_failure_never_retries() {
        let mut recovery = Recovery::default();
        recovery.next_delay(&lost(Duration::ZERO));
        for message in [
            "cleanup timed out",
            "Wayland connection lost",
            "native owner panicked",
        ] {
            assert!(
                recovery
                    .next_delay(&Failure::Fatal(message.into()))
                    .is_none()
            );
        }
    }
}
