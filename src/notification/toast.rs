use super::model::{LifecycleToken, NotificationRecord, Urgency};
use std::time::Duration;

const VISIBLE_CAPACITY: usize = 5;
const PENDING_CAPACITY: usize = 50;

/// Pure presentation membership for accepted toast-eligible notifications.
#[derive(Debug, Default)]
pub(super) struct ToastState {
    visible: Vec<LifecycleToken>,
    pending: Vec<LifecycleToken>,
}

impl ToastState {
    pub(super) fn admit(
        &mut self,
        lifecycle: LifecycleToken,
        records: &[NotificationRecord],
        now: Duration,
    ) {
        self.remove_stale(records, now);
        self.promote(records, now);
        if self.contains(lifecycle) || !is_active(lifecycle, records, now) {
            return;
        }
        if self.visible.len() < VISIBLE_CAPACITY {
            self.visible.push(lifecycle);
            return;
        }
        if self.pending.len() < PENDING_CAPACITY {
            self.pending.push(lifecycle);
            return;
        }

        let incoming = urgency_for(lifecycle, records);
        let evicted = match incoming {
            Urgency::Critical => oldest_with_urgency(&self.pending, records, Urgency::Normal)
                .or_else(|| oldest_with_urgency(&self.pending, records, Urgency::Low))
                .or(Some(0)),
            Urgency::Normal => oldest_with_urgency(&self.pending, records, Urgency::Low),
            Urgency::Low => None,
        };
        if let Some(index) = evicted {
            self.pending.remove(index);
            self.pending.push(lifecycle);
        }
    }

    pub(super) fn replace(
        &mut self,
        previous: LifecycleToken,
        replacement: LifecycleToken,
        records: &[NotificationRecord],
        now: Duration,
    ) {
        if let Some(index) = self.visible.iter().position(|token| *token == previous) {
            self.visible[index] = replacement;
        } else if let Some(index) = self.pending.iter().position(|token| *token == previous) {
            self.pending[index] = replacement;
        }
        self.remove_stale(records, now);
        self.promote(records, now);
    }

    pub(super) fn remove(
        &mut self,
        lifecycle: LifecycleToken,
        records: &[NotificationRecord],
        now: Duration,
    ) {
        self.visible.retain(|token| *token != lifecycle);
        self.pending.retain(|token| *token != lifecycle);
        self.remove_stale(records, now);
        self.promote(records, now);
    }

    /// Drops everything that is not critical, column and queue alike.
    ///
    /// Do not disturb asks for silence, not for a shorter queue. A normal notification already
    /// on screen when it goes on is exactly as unwanted as the one that would have arrived a
    /// second later, and leaving the column standing would make turning it on do nothing until
    /// the last card happened to expire. Criticals survive in both, because outranking this is
    /// the whole meaning of the urgency.
    pub(super) fn suppress_noncritical(&mut self, records: &[NotificationRecord], now: Duration) {
        self.remove_stale(records, now);
        self.visible
            .retain(|token| urgency_for(*token, records) == Urgency::Critical);
        self.pending
            .retain(|token| urgency_for(*token, records) == Urgency::Critical);
        self.promote(records, now);
    }

    /// Drops the whole presentation, queue included.
    ///
    /// Absolute by design, criticals included: its caller is the center taking the display over,
    /// and a critical toast left standing over the panel listing the same record would be the
    /// one notification shown twice. Nothing here touches the records themselves.
    pub(super) fn clear(&mut self) {
        self.visible.clear();
        self.pending.clear();
    }

    pub(super) fn visible(&self) -> &[LifecycleToken] {
        &self.visible
    }

    pub(super) fn pending(&self) -> &[LifecycleToken] {
        &self.pending
    }

    fn contains(&self, lifecycle: LifecycleToken) -> bool {
        self.visible.contains(&lifecycle) || self.pending.contains(&lifecycle)
    }

    fn remove_stale(&mut self, records: &[NotificationRecord], now: Duration) {
        self.visible.retain(|token| is_active(*token, records, now));
        self.pending.retain(|token| is_active(*token, records, now));
    }

    fn promote(&mut self, records: &[NotificationRecord], now: Duration) {
        while self.visible.len() < VISIBLE_CAPACITY {
            let Some(lifecycle) = self.pending.first().copied() else {
                break;
            };
            self.pending.remove(0);
            if is_active(lifecycle, records, now) {
                self.visible.push(lifecycle);
            }
        }
    }
}

fn is_active(lifecycle: LifecycleToken, records: &[NotificationRecord], now: Duration) -> bool {
    records.iter().any(|record| {
        record.lifecycle == lifecycle && record.deadline.is_none_or(|deadline| deadline > now)
    })
}

fn urgency_for(lifecycle: LifecycleToken, records: &[NotificationRecord]) -> Urgency {
    records
        .iter()
        .find(|record| record.lifecycle == lifecycle)
        .expect("toast membership only contains active lifecycle tokens")
        .urgency
}

fn oldest_with_urgency(
    pending: &[LifecycleToken],
    records: &[NotificationRecord],
    urgency: Urgency,
) -> Option<usize> {
    pending
        .iter()
        .position(|lifecycle| urgency_for(*lifecycle, records) == urgency)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notification::model::{LifecycleGeneration, NotificationId};

    fn token(id: u32, generation: u64) -> LifecycleToken {
        LifecycleToken {
            id: NotificationId::new(id).expect("test IDs are nonzero"),
            generation: LifecycleGeneration::new(generation),
        }
    }

    fn record(id: u32, urgency: Urgency, deadline: Option<Duration>) -> NotificationRecord {
        NotificationRecord {
            image: None,
            lifecycle: token(id, 1),
            app_name: String::new(),
            app_icon: String::new(),
            desktop_entry: String::new(),
            summary: String::new(),
            body: String::new(),
            actions: Vec::new(),
            urgency,
            body_links: Vec::new(),
            resident: false,
            received_at: Duration::ZERO,
            received_unix: 0,
            timeout: deadline,
            deadline,
            paused_remaining: None,
            file: None,
        }
    }

    fn admit_all(state: &mut ToastState, records: &[NotificationRecord]) {
        for record in records {
            state.admit(record.lifecycle, records, Duration::ZERO);
        }
    }

    #[test]
    fn first_five_are_visible_and_sixth_is_pending() {
        let records: Vec<_> = (1..=6)
            .map(|id| record(id, Urgency::Normal, None))
            .collect();
        let mut state = ToastState::default();

        admit_all(&mut state, &records);

        assert_eq!(
            state.visible(),
            records[..5]
                .iter()
                .map(|record| record.lifecycle)
                .collect::<Vec<_>>()
        );
        assert_eq!(state.pending(), &[records[5].lifecycle]);
    }

    #[test]
    fn close_promotes_the_oldest_pending_record() {
        let records: Vec<_> = (1..=7)
            .map(|id| record(id, Urgency::Normal, None))
            .collect();
        let mut state = ToastState::default();
        admit_all(&mut state, &records);

        state.remove(records[1].lifecycle, &records, Duration::ZERO);

        assert_eq!(state.visible()[4], records[5].lifecycle);
        assert_eq!(state.pending(), &[records[6].lifecycle]);
    }

    #[test]
    fn expired_pending_record_is_never_promoted() {
        let mut records: Vec<_> = (1..=5)
            .map(|id| record(id, Urgency::Normal, None))
            .collect();
        records.push(record(6, Urgency::Normal, Some(Duration::from_secs(1))));
        records.push(record(7, Urgency::Normal, None));
        let mut state = ToastState::default();
        admit_all(&mut state, &records);

        state.remove(records[0].lifecycle, &records, Duration::from_secs(1));

        assert!(!state.visible().contains(&records[5].lifecycle));
        assert_eq!(state.visible()[4], records[6].lifecycle);
        assert!(state.pending().is_empty());
    }

    #[test]
    fn pending_queue_is_capped_at_fifty() {
        let records: Vec<_> = (1..=56)
            .map(|id| record(id, Urgency::Normal, None))
            .collect();
        let mut state = ToastState::default();
        admit_all(&mut state, &records);

        assert_eq!(state.visible().len(), VISIBLE_CAPACITY);
        assert_eq!(state.pending().len(), PENDING_CAPACITY);
        assert!(!state.pending().contains(&records[55].lifecycle));
    }

    #[test]
    fn critical_overflow_evicts_normal_then_low_then_critical() {
        let mut records: Vec<_> = (1..=5)
            .map(|id| record(id, Urgency::Normal, None))
            .collect();
        records.extend((6..=55).map(|id| record(id, Urgency::Critical, None)));
        records[5].urgency = Urgency::Normal;
        records[6].urgency = Urgency::Low;
        records.push(record(56, Urgency::Critical, None));
        let mut state = ToastState::default();
        admit_all(&mut state, &records[..55]);

        state.admit(records[55].lifecycle, &records, Duration::ZERO);

        assert!(!state.pending().contains(&records[5].lifecycle));
        assert!(state.pending().contains(&records[55].lifecycle));

        let mut low_fallback_records: Vec<_> = (1..=5)
            .map(|id| record(id, Urgency::Normal, None))
            .collect();
        low_fallback_records.extend((6..=55).map(|id| record(id, Urgency::Critical, None)));
        low_fallback_records[5].urgency = Urgency::Low;
        low_fallback_records.push(record(56, Urgency::Critical, None));
        let mut low_fallback_state = ToastState::default();
        admit_all(&mut low_fallback_state, &low_fallback_records[..55]);
        low_fallback_state.admit(
            low_fallback_records[55].lifecycle,
            &low_fallback_records,
            Duration::ZERO,
        );
        assert!(
            !low_fallback_state
                .pending()
                .contains(&low_fallback_records[5].lifecycle)
        );

        let critical_records: Vec<_> = (1..=56)
            .map(|id| record(id, Urgency::Critical, None))
            .collect();
        let mut critical_state = ToastState::default();
        admit_all(&mut critical_state, &critical_records[..55]);
        critical_state.admit(
            critical_records[55].lifecycle,
            &critical_records,
            Duration::ZERO,
        );
        assert!(
            !critical_state
                .pending()
                .contains(&critical_records[5].lifecycle)
        );
    }

    #[test]
    fn normal_overflow_evicts_low_and_low_overflow_is_dropped() {
        let mut records: Vec<_> = (1..=5)
            .map(|id| record(id, Urgency::Normal, None))
            .collect();
        records.extend((6..=55).map(|id| record(id, Urgency::Critical, None)));
        records[5].urgency = Urgency::Low;
        records.push(record(56, Urgency::Normal, None));
        records.push(record(57, Urgency::Low, None));
        let mut state = ToastState::default();
        admit_all(&mut state, &records[..55]);

        state.admit(records[55].lifecycle, &records, Duration::ZERO);
        state.admit(records[56].lifecycle, &records, Duration::ZERO);

        assert!(!state.pending().contains(&records[5].lifecycle));
        assert!(state.pending().contains(&records[55].lifecycle));
        assert!(!state.pending().contains(&records[56].lifecycle));

        let mut no_low_records: Vec<_> = (1..=55)
            .map(|id| record(id, Urgency::Critical, None))
            .collect();
        no_low_records.push(record(56, Urgency::Normal, None));
        let mut no_low_state = ToastState::default();
        admit_all(&mut no_low_state, &no_low_records[..55]);
        no_low_state.admit(
            no_low_records[55].lifecycle,
            &no_low_records,
            Duration::ZERO,
        );
        assert!(
            !no_low_state
                .pending()
                .contains(&no_low_records[55].lifecycle)
        );
    }

    #[test]
    fn replacement_preserves_visible_or_pending_position_without_duplicates() {
        let mut records: Vec<_> = (1..=7)
            .map(|id| record(id, Urgency::Normal, None))
            .collect();
        let mut state = ToastState::default();
        admit_all(&mut state, &records);
        let visible_replacement = token(2, 2);
        records[1].lifecycle = visible_replacement;
        state.replace(token(2, 1), visible_replacement, &records, Duration::ZERO);
        let pending_replacement = token(7, 2);
        records[6].lifecycle = pending_replacement;
        state.replace(token(7, 1), pending_replacement, &records, Duration::ZERO);

        assert_eq!(state.visible()[1], visible_replacement);
        assert_eq!(state.pending()[1], pending_replacement);
        let members: Vec<_> = state.visible().iter().chain(state.pending()).collect();
        assert_eq!(members.len(), 7);
        assert_eq!(
            members
                .iter()
                .filter(|token| ***token == visible_replacement)
                .count(),
            1
        );
        assert_eq!(
            members
                .iter()
                .filter(|token| ***token == pending_replacement)
                .count(),
            1
        );
    }
}
