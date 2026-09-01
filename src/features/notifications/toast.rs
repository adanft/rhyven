use super::model::{LifecycleToken, NotificationRecord, Urgency};
use super::toast_stack::DEFAULT_VISIBLE_CARDS;
use std::time::Duration;

/// How deep the queue behind the column goes.
///
/// A bound rather than a promise: past this, an arriving notification only displaces one the
/// urgency policy below ranks under it. The record itself is kept regardless — this governs the
/// presentation, never the history.
pub(super) const PENDING_CAPACITY: usize = 32;

/// Pure presentation membership for accepted toast-eligible notifications.
#[derive(Debug)]
pub(super) struct ToastState {
    visible: Vec<LifecycleToken>,
    pending: Vec<LifecycleToken>,
    /// How many the column has room for, which is a property of the screen rather than of this
    /// policy. Held here so admission and drawing agree on one number.
    capacity: usize,
}

impl Default for ToastState {
    fn default() -> Self {
        Self {
            visible: Vec::new(),
            pending: Vec::new(),
            capacity: DEFAULT_VISIBLE_CARDS,
        }
    }
}

impl ToastState {
    /// Resizes the column to what the screen turned out to have room for.
    ///
    /// Growing pulls from the queue; shrinking pushes back onto the front of it rather than
    /// dropping anything, so a monitor that changed shape under the shell cannot swallow a
    /// notification the user never saw.
    pub(super) fn set_capacity(
        &mut self,
        capacity: usize,
        records: &[NotificationRecord],
        now: Duration,
    ) {
        self.capacity = capacity.max(1);
        if self.visible.len() > self.capacity {
            // The column is newest first, so what no longer fits is its oldest tail. The queue
            // is read from the front, and these are older than everything already waiting in
            // it, so they go back in front of it — in arrival order, not the order they were
            // lifted off in.
            let overflow = self.visible.split_off(self.capacity);
            let oldest_first: Vec<_> = overflow.into_iter().rev().collect();
            self.pending.splice(0..0, oldest_first);
        }
        self.remove_stale(records, now);
        self.promote(records, now);
    }

    pub(super) fn capacity(&self) -> usize {
        self.capacity
    }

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
        if self.visible.len() < self.capacity {
            self.place_visible(lifecycle, records);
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
        while self.visible.len() < self.capacity {
            let Some(lifecycle) = self.pending.first().copied() else {
                break;
            };
            self.pending.remove(0);
            if is_active(lifecycle, records, now) {
                self.place_visible(lifecycle, records);
            }
        }
    }

    /// Puts a toast in the column where it belongs, which is above everything older than it.
    ///
    /// The newest notification is the one nobody has read yet, so it goes on top and the rest
    /// move down under it. Decided from when each one arrived rather than from a convention
    /// about which end of the list is which: a toast can join the column from a fresh delivery,
    /// from the queue behind a full column, or from a screen that just got taller, and only its
    /// arrival is the same answer in all three.
    fn place_visible(&mut self, lifecycle: LifecycleToken, records: &[NotificationRecord]) {
        let arrival = arrival_of(lifecycle, records);
        let at = self
            .visible
            .iter()
            .position(|token| arrival_of(*token, records) <= arrival)
            .unwrap_or(self.visible.len());
        self.visible.insert(at, lifecycle);
    }
}

fn is_active(lifecycle: LifecycleToken, records: &[NotificationRecord], now: Duration) -> bool {
    records.iter().any(|record| {
        record.lifecycle == lifecycle && record.deadline.is_none_or(|deadline| deadline > now)
    })
}

/// When a toast arrived, which is what orders the column.
///
/// Monotonic, so it is immune to the clock changing under a running shell, and never compared
/// across a restart — nothing in a column outlives one.
fn arrival_of(lifecycle: LifecycleToken, records: &[NotificationRecord]) -> Duration {
    records
        .iter()
        .find(|record| record.lifecycle == lifecycle)
        .map_or(Duration::ZERO, |record| record.received_at)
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
    use crate::features::notifications::model::{LifecycleGeneration, NotificationId};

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
            // Distinct and increasing with the id, because the column is ordered by arrival
            // and a fixture where everything arrived at once could not tell right from wrong.
            received_at: Duration::from_millis(u64::from(id)),
            received_unix: 0,
            timeout: deadline,
            deadline,
            paused_remaining: None,
            file: None,
        }
    }

    /// A column of a length the test fixes itself.
    ///
    /// The real one follows the screen, and a test that read it from the default would start
    /// failing the day a different screen size became the sensible thing to assume.
    const TEST_VISIBLE: usize = 5;
    /// The point past which an arrival can only displace something ranked under it.
    const FULL: usize = TEST_VISIBLE + PENDING_CAPACITY;

    /// A column and a queue both filled to the brim, every record at the same urgency.
    fn filled(urgency: Urgency) -> Vec<NotificationRecord> {
        (1..=FULL as u32)
            .map(|id| record(id, urgency, None))
            .collect()
    }

    fn state_holding(visible: usize) -> ToastState {
        let mut state = ToastState::default();
        state.set_capacity(visible, &[], Duration::ZERO);
        state
    }

    fn admit_all(state: &mut ToastState, records: &[NotificationRecord]) {
        for record in records {
            state.admit(record.lifecycle, records, Duration::ZERO);
        }
    }

    #[test]
    fn a_shorter_column_puts_what_no_longer_fits_back_at_the_front_of_the_queue() {
        let records: Vec<_> = (1..=TEST_VISIBLE as u32)
            .map(|id| record(id, Urgency::Normal, None))
            .collect();
        let mut state = state_holding(TEST_VISIBLE);
        admit_all(&mut state, &records);

        state.set_capacity(2, &records, Duration::ZERO);

        // The two newest stay on screen, and nothing is dropped: a monitor that changed shape
        // under the shell must not swallow a notification the user never saw.
        assert_eq!(
            state.visible(),
            &[
                records[TEST_VISIBLE - 1].lifecycle,
                records[TEST_VISIBLE - 2].lifecycle
            ]
        );
        // The rest go back in front of the queue in arrival order, not in the order they were
        // lifted off the bottom of the column.
        assert_eq!(
            state.pending(),
            &records[..TEST_VISIBLE - 2]
                .iter()
                .map(|record| record.lifecycle)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_longer_column_fills_itself_from_the_queue() {
        let records: Vec<_> = (1..=TEST_VISIBLE as u32)
            .map(|id| record(id, Urgency::Normal, None))
            .collect();
        let mut state = state_holding(2);
        admit_all(&mut state, &records);
        assert_eq!(state.pending().len(), TEST_VISIBLE - 2);

        state.set_capacity(TEST_VISIBLE, &records, Duration::ZERO);

        assert_eq!(state.visible().len(), TEST_VISIBLE);
        assert!(state.pending().is_empty());
    }

    #[test]
    fn a_column_is_never_shortened_below_one() {
        let records = vec![record(1, Urgency::Normal, None)];
        let mut state = state_holding(TEST_VISIBLE);
        admit_all(&mut state, &records);

        state.set_capacity(0, &records, Duration::ZERO);

        assert_eq!(state.capacity(), 1);
        assert_eq!(state.visible(), &[records[0].lifecycle]);
    }

    #[test]
    fn the_column_fills_before_anything_queues_and_reads_newest_first() {
        let records: Vec<_> = (1..=TEST_VISIBLE as u32 + 1)
            .map(|id| record(id, Urgency::Normal, None))
            .collect();
        let mut state = state_holding(TEST_VISIBLE);

        admit_all(&mut state, &records);

        // Top of the column first: the newest is the one nobody has read yet.
        assert_eq!(
            state.visible(),
            records[..TEST_VISIBLE]
                .iter()
                .rev()
                .map(|record| record.lifecycle)
                .collect::<Vec<_>>()
        );
        assert_eq!(state.pending(), &[records[TEST_VISIBLE].lifecycle]);
    }

    #[test]
    fn close_promotes_the_oldest_pending_record() {
        let records: Vec<_> = (1..=TEST_VISIBLE as u32 + 2)
            .map(|id| record(id, Urgency::Normal, None))
            .collect();
        let mut state = state_holding(TEST_VISIBLE);
        admit_all(&mut state, &records);

        state.remove(records[1].lifecycle, &records, Duration::ZERO);

        // The oldest queued one takes the freed slot, and lands above every card older than it
        // — which, since it arrived after all of them, is the top.
        assert_eq!(state.visible()[0], records[TEST_VISIBLE].lifecycle);
        assert_eq!(state.pending(), &[records[TEST_VISIBLE + 1].lifecycle]);
    }

    #[test]
    fn expired_pending_record_is_never_promoted() {
        let mut records: Vec<_> = (1..=TEST_VISIBLE as u32)
            .map(|id| record(id, Urgency::Normal, None))
            .collect();
        records.push(record(
            TEST_VISIBLE as u32 + 1,
            Urgency::Normal,
            Some(Duration::from_secs(1)),
        ));
        records.push(record(TEST_VISIBLE as u32 + 2, Urgency::Normal, None));
        let mut state = state_holding(TEST_VISIBLE);
        admit_all(&mut state, &records);

        state.remove(records[0].lifecycle, &records, Duration::from_secs(1));

        assert!(!state.visible().contains(&records[TEST_VISIBLE].lifecycle));
        assert_eq!(state.visible()[0], records[TEST_VISIBLE + 1].lifecycle);
        assert!(state.pending().is_empty());
    }

    #[test]
    fn the_pending_queue_is_capped() {
        let total = FULL + 4;
        let records: Vec<_> = (1..=total)
            .map(|id| record(id as u32, Urgency::Normal, None))
            .collect();
        let mut state = state_holding(TEST_VISIBLE);
        admit_all(&mut state, &records);

        assert_eq!(state.visible().len(), TEST_VISIBLE);
        assert_eq!(state.pending().len(), PENDING_CAPACITY);
        // The last four arrived with nowhere to go, and nothing under them to displace.
        assert!(!state.pending().contains(&records[total - 1].lifecycle));
    }

    #[test]
    fn critical_overflow_evicts_normal_then_low_then_critical() {
        // A full column and a full queue behind it, then one more critical.
        let mut records = filled(Urgency::Critical);
        records[TEST_VISIBLE].urgency = Urgency::Normal;
        records[TEST_VISIBLE + 1].urgency = Urgency::Low;
        records.push(record(FULL as u32 + 1, Urgency::Critical, None));
        let mut state = state_holding(TEST_VISIBLE);
        admit_all(&mut state, &records[..FULL]);

        state.admit(records[FULL].lifecycle, &records, Duration::ZERO);

        // The normal goes first, before the low that sits right behind it.
        assert!(!state.pending().contains(&records[TEST_VISIBLE].lifecycle));
        assert!(state.pending().contains(&records[FULL].lifecycle));

        // With no normal to take, the low is next.
        let mut low_fallback_records = filled(Urgency::Critical);
        low_fallback_records[TEST_VISIBLE].urgency = Urgency::Low;
        low_fallback_records.push(record(FULL as u32 + 1, Urgency::Critical, None));
        let mut low_fallback_state = state_holding(TEST_VISIBLE);
        admit_all(&mut low_fallback_state, &low_fallback_records[..FULL]);
        low_fallback_state.admit(
            low_fallback_records[FULL].lifecycle,
            &low_fallback_records,
            Duration::ZERO,
        );
        assert!(
            !low_fallback_state
                .pending()
                .contains(&low_fallback_records[TEST_VISIBLE].lifecycle)
        );

        // And with nothing but criticals, the oldest one gives way rather than the new one
        // being dropped: a critical is never the notification that goes unshown.
        let mut critical_records = filled(Urgency::Critical);
        critical_records.push(record(FULL as u32 + 1, Urgency::Critical, None));
        let mut critical_state = state_holding(TEST_VISIBLE);
        admit_all(&mut critical_state, &critical_records[..FULL]);
        critical_state.admit(
            critical_records[FULL].lifecycle,
            &critical_records,
            Duration::ZERO,
        );
        assert!(
            !critical_state
                .pending()
                .contains(&critical_records[TEST_VISIBLE].lifecycle)
        );
    }

    #[test]
    fn normal_overflow_evicts_low_and_low_overflow_is_dropped() {
        let mut records = filled(Urgency::Critical);
        records[TEST_VISIBLE].urgency = Urgency::Low;
        records.push(record(FULL as u32 + 1, Urgency::Normal, None));
        records.push(record(FULL as u32 + 2, Urgency::Low, None));
        let mut state = state_holding(TEST_VISIBLE);
        admit_all(&mut state, &records[..FULL]);

        state.admit(records[FULL].lifecycle, &records, Duration::ZERO);
        state.admit(records[FULL + 1].lifecycle, &records, Duration::ZERO);

        // A normal takes the low's place, and the low behind it takes nobody's.
        assert!(!state.pending().contains(&records[TEST_VISIBLE].lifecycle));
        assert!(state.pending().contains(&records[FULL].lifecycle));
        assert!(!state.pending().contains(&records[FULL + 1].lifecycle));

        let mut no_low_records = filled(Urgency::Critical);
        no_low_records.push(record(FULL as u32 + 1, Urgency::Normal, None));
        let mut no_low_state = state_holding(TEST_VISIBLE);
        admit_all(&mut no_low_state, &no_low_records[..FULL]);
        no_low_state.admit(
            no_low_records[FULL].lifecycle,
            &no_low_records,
            Duration::ZERO,
        );
        assert!(
            !no_low_state
                .pending()
                .contains(&no_low_records[FULL].lifecycle)
        );
    }

    #[test]
    fn replacement_preserves_visible_or_pending_position_without_duplicates() {
        let total = TEST_VISIBLE as u32 + 2;
        let mut records: Vec<_> = (1..=total)
            .map(|id| record(id, Urgency::Normal, None))
            .collect();
        let mut state = state_holding(TEST_VISIBLE);
        admit_all(&mut state, &records);
        let visible_replacement = token(2, 2);
        records[1].lifecycle = visible_replacement;
        state.replace(token(2, 1), visible_replacement, &records, Duration::ZERO);
        let pending_replacement = token(total, 2);
        records[total as usize - 1].lifecycle = pending_replacement;
        state.replace(
            token(total, 1),
            pending_replacement,
            &records,
            Duration::ZERO,
        );

        // A replacement keeps the place its predecessor held: the user is looking at that card,
        // and moving it under them would be a different notification arriving.
        assert_eq!(
            state.visible()[TEST_VISIBLE - 2],
            visible_replacement,
            "the column reads newest first, so record 2 is second from the bottom"
        );
        assert_eq!(state.pending()[1], pending_replacement);
        let members: Vec<_> = state.visible().iter().chain(state.pending()).collect();
        assert_eq!(members.len(), total as usize);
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
