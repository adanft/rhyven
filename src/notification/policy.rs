use super::model::{Timeout, Urgency};
use std::time::Duration;

const LOW_DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
const NORMAL_DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) fn normalize_timeout(urgency: Urgency, timeout: Timeout) -> Option<Duration> {
    match timeout {
        Timeout::Explicit(Duration::ZERO) => None,
        Timeout::Explicit(timeout) => Some(timeout),
        Timeout::SenderDefault => match urgency {
            Urgency::Low => Some(LOW_DEFAULT_TIMEOUT),
            Urgency::Normal => Some(NORMAL_DEFAULT_TIMEOUT),
            Urgency::Critical => None,
        },
    }
}
