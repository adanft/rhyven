use super::model::{
    CloseReason, HistoryRecord, LifecycleGeneration, LifecycleToken, NotificationId,
    NotificationRecord, NotificationRequest, Urgency,
};
use super::policy::normalize_timeout;
use super::toast::ToastState;
use std::time::Duration;

const ACTIVE_CAPACITY: usize = 100;
/// The record half of the plan's 500-records-or-64-MiB retention bound. The byte half applies
/// to durable storage and its sidecars, so it lands with the store.
const HISTORY_CAPACITY: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NotificationEffect {
    /// Always emitted before the close of the same lifecycle, never on its own.
    ActionInvoked {
        lifecycle: LifecycleToken,
        key: String,
    },
    Close {
        lifecycle: LifecycleToken,
        reason: CloseReason,
    },
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ReducerOutcome {
    pub(crate) accepted: Option<LifecycleToken>,
    pub(crate) effects: Vec<NotificationEffect>,
}

/// Pure, in-memory notification-center history, bounded so a resident session cannot grow it
/// without limit. Durable storage is intentionally deferred.
#[derive(Debug, Default)]
struct HistoryState {
    records: Vec<HistoryRecord>,
}

impl HistoryState {
    fn entry_mut(&mut self, id: NotificationId) -> Option<&mut HistoryRecord> {
        self.records.iter_mut().find(|entry| entry.id == id)
    }

    /// Drops every stored path that no longer names a file.
    fn prune_missing_files(&mut self) {
        for entry in &mut self.records {
            if entry
                .file
                .as_deref()
                .is_some_and(|path| !std::path::Path::new(path).is_file())
            {
                entry.file = None;
            }
        }
    }

    fn record(&mut self, record: &NotificationRecord) {
        let snapshot = HistoryRecord {
            id: record.lifecycle.id,
            app_name: record.app_name.clone(),
            app_icon: record.app_icon.clone(),
            desktop_entry: record.desktop_entry.clone(),
            summary: record.summary.clone(),
            body: record.body.clone(),
            actions: record.actions.clone(),
            body_links: record.body_links.clone(),
            image: record.image.clone(),
            file: record.file.clone(),
            urgency: record.urgency,
            unread: true,
            received_unix: record.received_unix,
        };
        if let Some(index) = self
            .records
            .iter()
            .position(|entry| entry.id == snapshot.id)
        {
            self.records.remove(index);
        }
        self.records.insert(0, snapshot);
        // Newest-first ordering puts the oldest retained records last, so the overflow to drop
        // is always the tail. History eviction is silent: it closes no lifecycle and emits no
        // signal, unlike the active-record cap.
        self.records.truncate(HISTORY_CAPACITY);
    }

    fn records(&self) -> &[HistoryRecord] {
        &self.records
    }

    fn mark_all_read(&mut self) {
        for record in &mut self.records {
            record.unread = false;
        }
    }

    fn dismiss(&mut self, id: NotificationId) {
        self.records.retain(|record| record.id != id);
    }

    fn clear(&mut self) {
        self.records.clear();
    }

    fn replace(&mut self, mut records: Vec<HistoryRecord>) {
        records.truncate(HISTORY_CAPACITY);
        self.records = records;
    }
}

/// Pure active-notification state. Its caller supplies monotonic elapsed time.
#[derive(Debug)]
pub(crate) struct NotificationState {
    records: Vec<NotificationRecord>,
    toasts: ToastState,
    history: HistoryState,
    dnd_enabled: bool,
    center_open: bool,
    next_id: u32,
    next_generation: u64,
}

impl Default for NotificationState {
    fn default() -> Self {
        Self {
            records: Vec::new(),
            toasts: ToastState::default(),
            history: HistoryState::default(),
            dnd_enabled: false,
            center_open: false,
            next_id: 1,
            next_generation: 1,
        }
    }
}

impl NotificationState {
    /// Takes both clocks explicitly: `now` is monotonic and drives expiry, `received_unix` is
    /// wall-clock and only ever describes how old a record is.
    pub(crate) fn receive(
        &mut self,
        request: NotificationRequest,
        now: Duration,
        received_unix: u64,
    ) -> ReducerOutcome {
        if let Some(index) = request.replaces_id.and_then(|id| {
            self.records
                .iter()
                .position(|record| record.lifecycle.id == id)
        }) {
            let replaced = self.records.remove(index).lifecycle;
            let id = replaced.id;
            let transient = request.transient;
            let record = self.record_for(id, request, now, received_unix);
            let lifecycle = record.lifecycle;
            let urgency = record.urgency;
            self.retain(&record, transient);
            self.records.push(record);
            let was_visible: Vec<_> = self.toasts.visible().to_vec();
            let was_pending: Vec<_> = self.toasts.pending().to_vec();
            if self.toast_eligible(urgency) {
                self.toasts.replace(replaced, lifecycle, &self.records, now);
            } else {
                self.toasts.remove(replaced, &self.records, now);
            }
            self.sync_toast_membership(&was_visible, &was_pending, now);
            return ReducerOutcome {
                accepted: Some(lifecycle),
                effects: Vec::new(),
            };
        }

        let mut effects = Vec::new();
        let was_visible: Vec<_> = self.toasts.visible().to_vec();
        let was_pending: Vec<_> = self.toasts.pending().to_vec();
        if self.records.len() == ACTIVE_CAPACITY {
            let Some(index) = self.eviction_candidate(request.urgency) else {
                return ReducerOutcome::default();
            };
            let record = self.records.remove(index);
            self.toasts.remove(record.lifecycle, &self.records, now);
            effects.push(NotificationEffect::Close {
                lifecycle: record.lifecycle,
                reason: CloseReason::Undefined,
            });
        }

        let id = self.allocate_id();
        let transient = request.transient;
        let record = self.record_for(id, request, now, received_unix);
        let lifecycle = record.lifecycle;
        let urgency = record.urgency;
        self.retain(&record, transient);
        self.records.push(record);
        if self.toast_eligible(urgency) {
            self.toasts.admit(lifecycle, &self.records, now);
        }
        self.sync_toast_membership(&was_visible, &was_pending, now);
        ReducerOutcome {
            accepted: Some(lifecycle),
            effects,
        }
    }

    pub(crate) fn close(
        &mut self,
        lifecycle: LifecycleToken,
        reason: CloseReason,
        now: Duration,
    ) -> ReducerOutcome {
        let Some(index) = self
            .records
            .iter()
            .position(|record| record.lifecycle == lifecycle)
        else {
            return ReducerOutcome::default();
        };
        self.records.remove(index);
        let was_visible: Vec<_> = self.toasts.visible().to_vec();
        let was_pending: Vec<_> = self.toasts.pending().to_vec();
        self.toasts.remove(lifecycle, &self.records, now);
        self.sync_toast_membership(&was_visible, &was_pending, now);
        ReducerOutcome {
            accepted: None,
            effects: vec![NotificationEffect::Close { lifecycle, reason }],
        }
    }

    /// Invokes an action that is still on the current record. Anything else is inert: a stale
    /// generation, an unknown key, or an action the sender replaced away invokes nothing.
    pub(crate) fn invoke_action(
        &mut self,
        lifecycle: LifecycleToken,
        key: &str,
        now: Duration,
    ) -> ReducerOutcome {
        let Some(index) = self.records.iter().position(|record| {
            record.lifecycle == lifecycle && record.actions.iter().any(|action| action.key == key)
        }) else {
            return ReducerOutcome::default();
        };
        let invoked = NotificationEffect::ActionInvoked {
            lifecycle,
            key: key.to_owned(),
        };
        // A resident record survives its own actions, so a transport control cannot dismiss the
        // notification that carries the rest of the controls.
        if self.records[index].resident {
            return ReducerOutcome {
                accepted: None,
                effects: vec![invoked],
            };
        }
        self.records.remove(index);
        let was_visible: Vec<_> = self.toasts.visible().to_vec();
        let was_pending: Vec<_> = self.toasts.pending().to_vec();
        self.toasts.remove(lifecycle, &self.records, now);
        self.sync_toast_membership(&was_visible, &was_pending, now);
        ReducerOutcome {
            accepted: None,
            effects: vec![
                invoked,
                NotificationEffect::Close {
                    lifecycle,
                    reason: CloseReason::Dismissed,
                },
            ],
        }
    }

    pub(crate) fn expire(&mut self, lifecycle: LifecycleToken, now: Duration) -> ReducerOutcome {
        let Some(index) = self.records.iter().position(|record| {
            record.lifecycle == lifecycle && record.deadline.is_some_and(|deadline| deadline <= now)
        }) else {
            return ReducerOutcome::default();
        };
        self.records.remove(index);
        let was_visible: Vec<_> = self.toasts.visible().to_vec();
        let was_pending: Vec<_> = self.toasts.pending().to_vec();
        self.toasts.remove(lifecycle, &self.records, now);
        self.sync_toast_membership(&was_visible, &was_pending, now);
        ReducerOutcome {
            accepted: None,
            effects: vec![NotificationEffect::Close {
                lifecycle,
                reason: CloseReason::Expired,
            }],
        }
    }

    pub(crate) fn records(&self) -> &[NotificationRecord] {
        &self.records
    }

    /// Pauses one record's expiry for as long as its toast is hovered. A record with nothing to
    /// pause — persistent (no deadline), or already paused — is left untouched, so this is safe
    /// to call on an index that turned out not to be who the caller thought it was.
    pub(crate) fn pause_expiry(&mut self, lifecycle: LifecycleToken, now: Duration) {
        let Some(record) = self
            .records
            .iter_mut()
            .find(|record| record.lifecycle == lifecycle)
        else {
            return;
        };
        let Some(deadline) = record.deadline else {
            return;
        };
        if record.paused_remaining.is_some() {
            return;
        }
        record.paused_remaining = Some(deadline.saturating_sub(now));
        record.deadline = None;
    }

    /// Resumes a paused record's expiry from the time remaining when it was paused, never
    /// resetting to the full timeout. A record that was not paused is left untouched.
    pub(crate) fn resume_expiry(&mut self, lifecycle: LifecycleToken, now: Duration) {
        let Some(record) = self
            .records
            .iter_mut()
            .find(|record| record.lifecycle == lifecycle)
        else {
            return;
        };
        let Some(remaining) = record.paused_remaining.take() else {
            return;
        };
        record.deadline = Some(now.saturating_add(remaining));
    }

    /// Tells the presentation how many cards the screen turned out to have room for.
    ///
    /// The column's length is a property of the output, not of this policy, so it arrives from
    /// the runtime once the compositor has said how tall its screens are. Anything demoted by a
    /// shrink goes back to the front of the queue with its clock frozen again, exactly as if it
    /// had never been promoted.
    pub(crate) fn set_visible_capacity(&mut self, capacity: usize, now: Duration) {
        if capacity == self.toasts.capacity() {
            return;
        }
        let was_visible: Vec<_> = self.toasts.visible().to_vec();
        let was_pending: Vec<_> = self.toasts.pending().to_vec();
        self.toasts.set_capacity(capacity, &self.records, now);
        self.sync_toast_membership(&was_visible, &was_pending, now);
    }

    pub(crate) fn visible_capacity(&self) -> usize {
        self.toasts.capacity()
    }

    pub(crate) fn set_dnd_enabled(&mut self, enabled: bool, now: Duration) {
        self.dnd_enabled = enabled;
        if !enabled {
            return;
        }
        let was_visible: Vec<_> = self.toasts.visible().to_vec();
        let was_pending: Vec<_> = self.toasts.pending().to_vec();
        self.toasts.suppress_noncritical(&self.records, now);
        self.sync_toast_membership(&was_visible, &was_pending, now);
        // Anything dropped for not being critical has left the presentation for good. A queued
        // one had its expiry frozen so a full column could not let it die unseen; with no toast
        // left to ever thaw it, its clock starts again here — the same reason the center does
        // it. Records that were never frozen are untouched by this.
        for lifecycle in was_visible.into_iter().chain(was_pending) {
            if !self.toasts.visible().contains(&lifecycle)
                && !self.toasts.pending().contains(&lifecycle)
            {
                self.resume_expiry(lifecycle, now);
            }
        }
    }

    /// Freezes expiry for anything the toast set just queued and thaws it for anything it just
    /// promoted to visible, so a record's deadline always matches whether it is actually on
    /// screen — ported from Noctalia, which does the same to stop a notification queued behind
    /// a full toast column from silently dying before it ever gets shown.
    ///
    /// Only transitions are touched: an already-visible record that neither `was_visible` nor
    /// the toast set's current membership disagree on is left completely alone, so this can
    /// never fight an unrelated pause — hovering a card, for instance — on a record that didn't
    /// actually move.
    fn sync_toast_membership(
        &mut self,
        was_visible: &[LifecycleToken],
        was_pending: &[LifecycleToken],
        now: Duration,
    ) {
        let newly_visible: Vec<_> = self
            .toasts
            .visible()
            .iter()
            .copied()
            .filter(|lifecycle| !was_visible.contains(lifecycle))
            .collect();
        let newly_pending: Vec<_> = self
            .toasts
            .pending()
            .iter()
            .copied()
            .filter(|lifecycle| !was_pending.contains(lifecycle))
            .collect();
        for lifecycle in newly_visible {
            self.resume_expiry(lifecycle, now);
        }
        for lifecycle in newly_pending {
            self.pause_expiry(lifecycle, now);
        }
    }

    pub(crate) fn dnd_enabled(&self) -> bool {
        self.dnd_enabled
    }

    /// Restores center-only history. Restored records never become active or toast-eligible,
    /// and they emit no retroactive signal, so a restart cannot replay past notifications.
    pub(crate) fn restore(&mut self, records: Vec<HistoryRecord>, dnd_enabled: bool) {
        self.history.replace(records);
        if let Some(highest) = self
            .history
            .records()
            .iter()
            .map(|record| record.id.get())
            .max()
        {
            self.next_id = highest.wrapping_add(1);
            if self.next_id == 0 {
                self.next_id = 1;
            }
        }
        self.dnd_enabled = dnd_enabled;
    }

    pub(crate) fn history(&self) -> &[HistoryRecord] {
        self.history.records()
    }

    /// Opens the future center presentation and consumes the unread-history indicator.
    /// Repeating this action is intentionally idempotent.
    ///
    /// The center takes the display over, so the toast presentation ends with it: a record the
    /// panel already lists is not also a card floating over that panel. Only the presentation
    /// ends — no record is closed, none stops being actionable, and nothing is signalled to the
    /// sender. Opening a panel is not an answer to a notification.
    pub(crate) fn open_center(&mut self, now: Duration) {
        self.center_open = true;
        self.history.mark_all_read();
        // A queued toast had its expiry frozen so a full column could not let it die unseen.
        // The center is where it is seen now, so its clock starts again rather than staying
        // frozen with no toast left to ever thaw it.
        let queued: Vec<_> = self.toasts.pending().to_vec();
        self.toasts.clear();
        for lifecycle in queued {
            self.resume_expiry(lifecycle, now);
        }
    }

    pub(crate) fn close_center(&mut self) {
        self.center_open = false;
    }

    pub(crate) fn center_open(&self) -> bool {
        self.center_open
    }

    pub(crate) fn clear_history(&mut self) {
        self.history.clear();
    }

    /// Drops the file one record named, keeping the record itself.
    ///
    /// What a button that no longer works looks like from the inside: the notification is still
    /// history worth reading, and the only part of it that stopped being true is the path.
    pub(crate) fn forget_file(&mut self, id: NotificationId) {
        if let Some(entry) = self.history.entry_mut(id) {
            entry.file = None;
        }
    }

    /// Drops every stored path that no longer names a file.
    ///
    /// Bounded and deliberate: run when history is restored and when the center opens, not on
    /// every paint. A file deleted while the panel is already up keeps its button until one of
    /// those, and pressing it says so rather than doing nothing.
    pub(crate) fn prune_missing_files(&mut self) {
        self.history.prune_missing_files();
    }

    /// Removes one stored record. Like clearing, it never closes an active notification.
    pub(crate) fn dismiss_history(&mut self, id: NotificationId) {
        self.history.dismiss(id);
    }

    /// The bounded, current presentation membership. Records remain authoritative.
    pub(crate) fn visible_toasts(&self) -> &[LifecycleToken] {
        self.toasts.visible()
    }

    pub(crate) fn next_deadline(&self) -> Option<Duration> {
        self.records
            .iter()
            .filter_map(|record| record.deadline)
            .min()
    }

    /// A transient record is presented but never retained. Replacing a retained record with a
    /// transient one also drops the stale entry, so history never holds a transient record.
    fn retain(&mut self, record: &NotificationRecord, transient: bool) {
        if transient {
            self.history.dismiss(record.lifecycle.id);
        } else {
            self.history.record(record);
        }
    }

    fn record_for(
        &mut self,
        id: NotificationId,
        request: NotificationRequest,
        now: Duration,
        received_unix: u64,
    ) -> NotificationRecord {
        let timeout = normalize_timeout(request.urgency, request.timeout);
        NotificationRecord {
            lifecycle: LifecycleToken {
                id,
                generation: self.allocate_generation(),
            },
            app_name: request.app_name,
            app_icon: request.app_icon,
            desktop_entry: request.desktop_entry,
            summary: request.summary,
            body: request.body,
            actions: request.actions,
            urgency: request.urgency,
            body_links: request.body_links,
            resident: request.resident,
            image: request.image,
            file: request.file,
            received_at: now,
            received_unix,
            timeout,
            deadline: timeout.map(|timeout| now.saturating_add(timeout)),
            paused_remaining: None,
        }
    }

    /// Whether an arrival becomes a toast at all.
    ///
    /// Two independent reasons say no. Do-not-disturb silences everything but critical, which is
    /// the message the user cannot afford to miss. An open center silences everything including
    /// critical, because the panel underneath is already showing the same record — this is not
    /// about not disturbing anyone, it is about not saying the same thing twice.
    fn toast_eligible(&self, urgency: Urgency) -> bool {
        !self.center_open && (!self.dnd_enabled || urgency == Urgency::Critical)
    }

    fn allocate_id(&mut self) -> NotificationId {
        loop {
            let candidate =
                NotificationId::new(self.next_id).expect("zero is skipped before allocation");
            self.next_id = self.next_id.wrapping_add(1);
            if self.next_id == 0 {
                self.next_id = 1;
            }
            if self
                .records
                .iter()
                .all(|record| record.lifecycle.id != candidate)
                && self
                    .history
                    .records()
                    .iter()
                    .all(|record| record.id != candidate)
            {
                return candidate;
            }
        }
    }

    fn allocate_generation(&mut self) -> LifecycleGeneration {
        let generation = LifecycleGeneration::new(self.next_generation);
        self.next_generation = self.next_generation.wrapping_add(1);
        if self.next_generation == 0 {
            self.next_generation = 1;
        }
        generation
    }

    fn eviction_candidate(&self, incoming: Urgency) -> Option<usize> {
        self.records
            .iter()
            .position(|record| record.urgency == Urgency::Normal)
            .or_else(|| {
                self.records
                    .iter()
                    .position(|record| record.urgency == Urgency::Low)
            })
            .or_else(|| {
                (incoming == Urgency::Critical)
                    .then(|| {
                        self.records
                            .iter()
                            .position(|record| record.urgency == Urgency::Critical)
                    })
                    .flatten()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::notifications::toast::PENDING_CAPACITY;
    use crate::features::notifications::toast_stack::DEFAULT_VISIBLE_CARDS;

    /// Fixtures pin the wall clock so an assertion never depends on when the suite ran.
    const TEST_WALL_CLOCK: u64 = 1_700_000_000;
    use crate::features::notifications::model::{NotificationAction, Timeout};

    #[derive(Default)]
    struct FakeClock(Duration);

    impl FakeClock {
        fn now(&self) -> Duration {
            self.0
        }

        fn advance(&mut self, duration: Duration) {
            self.0 = self.0.saturating_add(duration);
        }
    }

    fn request(urgency: Urgency, timeout: Timeout) -> NotificationRequest {
        NotificationRequest {
            image: None,
            replaces_id: None,
            app_name: "test app".into(),
            app_icon: "example".into(),
            desktop_entry: "org.example.App".into(),
            summary: "summary".into(),
            body: "body".into(),
            actions: Vec::new(),
            urgency,
            timeout,
            body_links: Vec::new(),
            resident: false,
            transient: false,
            file: None,
        }
    }

    fn accepted(outcome: ReducerOutcome) -> LifecycleToken {
        outcome.accepted.expect("notification should be accepted")
    }

    #[test]
    fn allocation_is_nonzero() {
        let mut state = NotificationState::default();
        let lifecycle = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        assert_ne!(lifecycle.id.get(), 0);
    }

    #[test]
    fn opening_the_center_ends_the_toast_presentation_without_answering_anything() {
        let mut state = NotificationState::default();
        let urgencies = [
            Urgency::Low,
            Urgency::Normal,
            Urgency::Critical,
            Urgency::Normal,
        ];
        let lifecycles: Vec<_> = urgencies
            .iter()
            .map(|urgency| {
                accepted(state.receive(
                    request(*urgency, Timeout::SenderDefault),
                    Duration::ZERO,
                    TEST_WALL_CLOCK,
                ))
            })
            .collect();
        assert_eq!(state.visible_toasts().len(), lifecycles.len());

        state.open_center(Duration::ZERO);

        // Nothing floats over the panel listing the same records — critical included, because
        // this is not do-not-disturb: it is the same message refusing to be shown twice.
        assert!(state.visible_toasts().is_empty());
        assert!(state.toasts.pending().is_empty());
        // The records are untouched. Opening a panel is not an answer to a notification, so
        // every one of them is still live, still actionable, and still owes its sender a close.
        assert_eq!(state.records().len(), lifecycles.len());
        for lifecycle in &lifecycles {
            assert!(
                state
                    .records()
                    .iter()
                    .any(|record| record.lifecycle == *lifecycle)
            );
            assert!(state.history().iter().any(|entry| entry.id == lifecycle.id));
        }
    }

    #[test]
    fn an_open_center_never_lets_the_same_record_arrive_as_a_toast_as_well() {
        let mut state = NotificationState::default();
        state.open_center(Duration::ZERO);

        for urgency in [Urgency::Low, Urgency::Normal, Urgency::Critical] {
            let lifecycle = accepted(state.receive(
                request(urgency, Timeout::SenderDefault),
                Duration::ZERO,
                TEST_WALL_CLOCK,
            ));
            // Delivered, listed, and answerable — just not shown twice.
            assert!(state.history().iter().any(|entry| entry.id == lifecycle.id));
            assert!(
                state
                    .records()
                    .iter()
                    .any(|record| record.lifecycle == lifecycle)
            );
        }
        assert!(state.visible_toasts().is_empty());
        assert!(state.toasts.pending().is_empty());

        // Closing it hands the display back: the next arrival is a toast again.
        state.close_center();
        let after = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        assert_eq!(state.visible_toasts(), &[after]);
    }

    #[test]
    fn a_queued_toast_the_center_took_over_starts_its_clock_again() {
        let mut state = NotificationState::default();
        let mut clock = FakeClock::default();
        // Fill the visible column, then queue one behind it. The queued one is frozen so a full
        // column cannot let it die before anyone sees it.
        let queued = (0..7)
            .map(|_| {
                accepted(state.receive(
                    request(Urgency::Normal, Timeout::Explicit(Duration::from_secs(5))),
                    clock.now(),
                    TEST_WALL_CLOCK,
                ))
            })
            .last()
            .expect("the loop accepts at least one");
        assert!(state.toasts.pending().contains(&queued));
        assert!(deadline_of(&state, queued).is_none());

        clock.advance(Duration::from_secs(30));
        state.open_center(clock.now());

        // The center is where it is read now, so the freeze ends with the queue rather than
        // outliving it and leaving a record that can never expire.
        let deadline = deadline_of(&state, queued).expect("the queued record thaws");
        assert_eq!(deadline, clock.now() + Duration::from_secs(5));
    }

    #[test]
    fn opening_center_is_idempotent_and_marks_history_read() {
        let mut state = NotificationState::default();
        let lifecycle = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        assert_eq!(state.history()[0].id, lifecycle.id);
        assert!(state.history()[0].unread);

        state.open_center(Duration::ZERO);
        state.open_center(Duration::ZERO);

        assert!(state.center_open());
        assert!(state.history().iter().all(|entry| !entry.unread));

        state.close_center();
        state.close_center();

        assert!(!state.center_open());
        assert_eq!(state.history().len(), 1);
    }

    #[test]
    fn history_is_bounded_and_evicts_its_oldest_record_silently() {
        let mut state = NotificationState::default();
        let oldest = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        for _ in 1..HISTORY_CAPACITY {
            let _ = state.receive(
                request(Urgency::Normal, Timeout::SenderDefault),
                Duration::ZERO,
                TEST_WALL_CLOCK,
            );
        }

        assert_eq!(state.history().len(), HISTORY_CAPACITY);
        assert_eq!(state.history().last().expect("full history").id, oldest.id);

        let outcome = state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        );
        let newest = outcome.accepted.expect("notification should be accepted");

        assert_eq!(state.history().len(), HISTORY_CAPACITY);
        assert_eq!(state.history()[0].id, newest.id);
        assert!(!state.history().iter().any(|entry| entry.id == oldest.id));
        assert!(
            !outcome
                .effects
                .iter()
                .any(|effect| matches!(effect, NotificationEffect::Close { lifecycle, .. } if lifecycle.id == oldest.id))
        );
    }

    #[test]
    fn a_replacement_at_a_full_history_promotes_without_evicting() {
        let mut state = NotificationState::default();
        let mut lifecycles = Vec::new();
        for _ in 0..HISTORY_CAPACITY {
            lifecycles.push(accepted(state.receive(
                request(Urgency::Normal, Timeout::SenderDefault),
                Duration::ZERO,
                TEST_WALL_CLOCK,
            )));
        }
        let oldest = lifecycles[0];
        let retained: Vec<_> = state.history().iter().map(|entry| entry.id).collect();

        let mut replacement = request(Urgency::Normal, Timeout::SenderDefault);
        replacement.replaces_id = Some(lifecycles[HISTORY_CAPACITY - 1].id);
        let promoted =
            accepted(state.receive(replacement, Duration::from_secs(1), TEST_WALL_CLOCK));

        assert_eq!(state.history().len(), HISTORY_CAPACITY);
        assert_eq!(state.history()[0].id, promoted.id);
        assert!(state.history().iter().any(|entry| entry.id == oldest.id));
        assert_eq!(
            state
                .history()
                .iter()
                .map(|entry| entry.id)
                .collect::<std::collections::BTreeSet<_>>(),
            retained
                .into_iter()
                .collect::<std::collections::BTreeSet<_>>()
        );
    }

    fn with_actions(keys: &[&str]) -> NotificationRequest {
        let mut request = request(Urgency::Normal, Timeout::SenderDefault);
        request.actions = keys
            .iter()
            .map(|key| NotificationAction {
                key: (*key).into(),
                label: format!("Label for {key}"),
            })
            .collect();
        request
    }

    #[test]
    fn a_valid_action_signals_before_exactly_one_close() {
        let mut state = NotificationState::default();
        let lifecycle = accepted(state.receive(
            with_actions(&["default", "archive"]),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));

        let outcome = state.invoke_action(lifecycle, "archive", Duration::ZERO);

        assert_eq!(
            outcome.effects,
            vec![
                NotificationEffect::ActionInvoked {
                    lifecycle,
                    key: "archive".into(),
                },
                NotificationEffect::Close {
                    lifecycle,
                    reason: CloseReason::Dismissed,
                },
            ]
        );
        assert!(state.records().is_empty());
        assert!(!state.visible_toasts().contains(&lifecycle));
        // The lifecycle is spent: nothing can emit a second close for it.
        assert!(
            state
                .close(lifecycle, CloseReason::Requested, Duration::ZERO)
                .effects
                .is_empty()
        );
        assert!(
            state
                .invoke_action(lifecycle, "archive", Duration::ZERO)
                .effects
                .is_empty()
        );
    }

    #[test]
    fn only_an_action_on_the_current_record_invokes() {
        let mut state = NotificationState::default();
        let original =
            accepted(state.receive(with_actions(&["archive"]), Duration::ZERO, TEST_WALL_CLOCK));
        let mut replacement = with_actions(&["open"]);
        replacement.replaces_id = Some(original.id);
        let current = accepted(state.receive(replacement, Duration::ZERO, TEST_WALL_CLOCK));

        // A key the sender replaced away, a key that never existed, and a stale generation are
        // all inert rather than closing the live record.
        assert!(
            state
                .invoke_action(current, "archive", Duration::ZERO)
                .effects
                .is_empty()
        );
        assert!(
            state
                .invoke_action(current, "unknown", Duration::ZERO)
                .effects
                .is_empty()
        );
        assert!(
            state
                .invoke_action(original, "open", Duration::ZERO)
                .effects
                .is_empty()
        );
        assert_eq!(state.records().len(), 1);

        assert_eq!(
            state.invoke_action(current, "open", Duration::ZERO).effects,
            vec![
                NotificationEffect::ActionInvoked {
                    lifecycle: current,
                    key: "open".into(),
                },
                NotificationEffect::Close {
                    lifecycle: current,
                    reason: CloseReason::Dismissed,
                },
            ]
        );
    }

    #[test]
    fn a_resident_record_survives_its_own_actions() {
        let mut state = NotificationState::default();
        let mut request = with_actions(&["play", "next"]);
        request.resident = true;
        let lifecycle = accepted(state.receive(request, Duration::ZERO, TEST_WALL_CLOCK));

        let first = state.invoke_action(lifecycle, "play", Duration::ZERO);

        // The signal is emitted, but no close: the remaining controls stay on screen.
        assert_eq!(
            first.effects,
            vec![NotificationEffect::ActionInvoked {
                lifecycle,
                key: "play".into(),
            }]
        );
        assert_eq!(state.records().len(), 1);
        assert!(state.visible_toasts().contains(&lifecycle));

        // A transport control can be pressed repeatedly.
        assert_eq!(
            state
                .invoke_action(lifecycle, "next", Duration::ZERO)
                .effects,
            vec![NotificationEffect::ActionInvoked {
                lifecycle,
                key: "next".into(),
            }]
        );
        // Residency changes nothing about explicit closing or expiry.
        assert_eq!(
            state
                .close(lifecycle, CloseReason::Requested, Duration::ZERO)
                .effects
                .len(),
            1
        );
    }

    #[test]
    fn a_transient_record_is_presented_but_never_retained() {
        let mut state = NotificationState::default();
        let mut request = request(Urgency::Normal, Timeout::SenderDefault);
        request.transient = true;

        let lifecycle = accepted(state.receive(request, Duration::ZERO, TEST_WALL_CLOCK));

        assert!(state.history().is_empty());
        assert_eq!(state.records().len(), 1);
        assert!(state.visible_toasts().contains(&lifecycle));
    }

    #[test]
    fn a_transient_replacement_drops_the_entry_it_replaces() {
        let mut state = NotificationState::default();
        let retained = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        assert_eq!(state.history().len(), 1);

        let mut replacement = request(Urgency::Normal, Timeout::SenderDefault);
        replacement.replaces_id = Some(retained.id);
        replacement.transient = true;
        let _ = state.receive(replacement, Duration::ZERO, TEST_WALL_CLOCK);

        // History never holds a transient record, not even a stale one it replaced.
        assert!(state.history().is_empty());
        assert_eq!(state.records().len(), 1);
    }

    #[test]
    fn an_actionless_notification_invokes_nothing() {
        let mut state = NotificationState::default();
        let lifecycle = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));

        assert!(
            state
                .invoke_action(lifecycle, "default", Duration::ZERO)
                .effects
                .is_empty()
        );
        assert_eq!(state.records().len(), 1);
    }

    #[test]
    fn invoked_actions_stay_in_history() {
        let mut state = NotificationState::default();
        let lifecycle =
            accepted(state.receive(with_actions(&["open"]), Duration::ZERO, TEST_WALL_CLOCK));

        let _ = state.invoke_action(lifecycle, "open", Duration::ZERO);

        assert_eq!(state.history().len(), 1);
        assert_eq!(state.history()[0].id, lifecycle.id);
        assert_eq!(state.history()[0].actions.len(), 1);
    }

    #[test]
    fn the_two_clocks_stay_independent() {
        let mut state = NotificationState::default();

        let lifecycle = accepted(state.receive(
            request(Urgency::Normal, Timeout::Explicit(Duration::from_secs(3))),
            Duration::from_secs(40),
            TEST_WALL_CLOCK,
        ));
        let stored = &state.records()[0];

        // Expiry follows monotonic elapsed time, which says nothing about the wall clock, while
        // the displayed age follows the wall clock, which says nothing about expiry.
        assert_eq!(stored.received_at, Duration::from_secs(40));
        assert_eq!(stored.deadline, Some(Duration::from_secs(43)));
        assert_eq!(stored.received_unix, TEST_WALL_CLOCK);
        assert_eq!(state.history()[0].received_unix, TEST_WALL_CLOCK);
        assert_eq!(state.history()[0].app_name, "test app");
        assert!(
            state
                .expire(lifecycle, Duration::from_secs(43))
                .effects
                .len()
                == 1
        );
    }

    #[test]
    fn restored_history_is_center_only_and_emits_nothing() {
        let mut state = NotificationState::default();
        let live = accepted(state.receive(
            request(Urgency::Critical, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        let restored = HistoryRecord {
            image: None,
            id: NotificationId::new(4242).expect("nonzero identifier"),
            app_name: "previous".into(),
            app_icon: String::new(),
            desktop_entry: String::new(),
            summary: "from a previous session".into(),
            body: "body".into(),
            actions: Vec::new(),
            body_links: Vec::new(),
            urgency: Urgency::Critical,
            unread: true,
            received_unix: 0,
            file: None,
        };

        state.restore(vec![restored.clone()], true);

        assert_eq!(state.history(), &[restored]);
        assert!(state.dnd_enabled());
        // A restored record is never active, never toast-eligible, and has no deadline, so a
        // restart can neither replay a toast nor emit a retroactive close.
        assert_eq!(state.records().len(), 1);
        assert_eq!(state.records()[0].lifecycle, live);
        assert_eq!(state.visible_toasts(), &[live]);
        assert_eq!(state.next_deadline(), None);
    }

    #[test]
    fn restored_ids_are_not_reused_by_the_next_notification() {
        let mut state = NotificationState::default();
        let restored: Vec<_> = [1, 2]
            .into_iter()
            .map(|id| HistoryRecord {
                image: None,
                id: NotificationId::new(id).expect("nonzero identifier"),
                app_name: "previous".into(),
                app_icon: String::new(),
                desktop_entry: String::new(),
                summary: "from a previous session".into(),
                body: "body".into(),
                actions: Vec::new(),
                body_links: Vec::new(),
                urgency: Urgency::Normal,
                unread: false,
                received_unix: 0,
                file: None,
            })
            .collect();
        state.restore(restored, false);

        let next = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));

        assert_eq!(next.id.get(), 3);
    }

    #[test]
    fn a_restored_history_is_truncated_to_its_bound() {
        let mut state = NotificationState::default();
        let records: Vec<_> = (1..=HISTORY_CAPACITY as u32 + 25)
            .map(|id| HistoryRecord {
                image: None,
                id: NotificationId::new(id).expect("nonzero identifier"),
                app_name: "app".into(),
                app_icon: String::new(),
                desktop_entry: String::new(),
                summary: "summary".into(),
                body: "body".into(),
                actions: Vec::new(),
                body_links: Vec::new(),
                urgency: Urgency::Normal,
                unread: false,
                received_unix: 0,
                file: None,
            })
            .collect();

        state.restore(records, false);

        assert_eq!(state.history().len(), HISTORY_CAPACITY);
        assert_eq!(state.history()[0].id.get(), 1);
    }

    #[test]
    fn dismissing_history_keeps_the_active_record_and_its_lifecycle() {
        let mut state = NotificationState::default();
        let dismissed = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        let kept = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));

        state.dismiss_history(dismissed.id);
        state.dismiss_history(dismissed.id);

        assert_eq!(
            state
                .history()
                .iter()
                .map(|entry| entry.id)
                .collect::<Vec<_>>(),
            vec![kept.id]
        );
        assert_eq!(state.records().len(), 2);
        assert!(state.visible_toasts().contains(&dismissed));
    }

    #[test]
    fn allocation_skips_collisions_across_wrap() {
        let mut state = NotificationState::default();
        let first = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        state.next_id = u32::MAX;
        let maximum = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        state.next_id = u32::MAX;
        let wrapped = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));

        assert_eq!(first.id.get(), 1);
        assert_eq!(maximum.id.get(), u32::MAX);
        assert_eq!(wrapped.id.get(), 2);
    }

    #[test]
    fn valid_replacement_keeps_id_renews_lifecycle_and_promotes_order() {
        let mut state = NotificationState::default();
        let first = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        let second = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        let mut replacement = request(Urgency::Low, Timeout::Explicit(Duration::from_secs(3)));
        replacement.replaces_id = Some(first.id);
        replacement.actions = vec![NotificationAction {
            key: "open".into(),
            label: "Open".into(),
        }];

        let replaced =
            accepted(state.receive(replacement, Duration::from_secs(7), TEST_WALL_CLOCK));

        assert_eq!(replaced.id, first.id);
        assert_ne!(replaced.generation, first.generation);
        assert_eq!(state.records()[0].lifecycle, second);
        assert_eq!(state.records()[1].lifecycle, replaced);
        assert_eq!(state.records()[1].actions.len(), 1);
        assert_eq!(state.records()[1].deadline, Some(Duration::from_secs(10)));
    }

    #[test]
    fn unknown_replacement_allocates_a_new_notification() {
        let mut state = NotificationState::default();
        let known = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        let mut replacement = request(Urgency::Normal, Timeout::SenderDefault);
        replacement.replaces_id = NotificationId::new(99);

        let received = accepted(state.receive(replacement, Duration::ZERO, TEST_WALL_CLOCK));

        assert_ne!(received.id, known.id);
        assert_eq!(state.records().len(), 2);
    }

    #[test]
    fn replacement_resolves_before_cap_admission() {
        let mut state = NotificationState::default();
        let first = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        for _ in 1..ACTIVE_CAPACITY {
            let _ = state.receive(
                request(Urgency::Normal, Timeout::SenderDefault),
                Duration::ZERO,
                TEST_WALL_CLOCK,
            );
        }
        let mut replacement = request(Urgency::Critical, Timeout::SenderDefault);
        replacement.replaces_id = Some(first.id);

        let outcome = state.receive(replacement, Duration::from_secs(1), TEST_WALL_CLOCK);

        assert!(outcome.accepted.is_some());
        assert!(outcome.effects.is_empty());
        assert_eq!(state.records().len(), ACTIVE_CAPACITY);
    }

    #[test]
    fn defaults_and_explicit_timeouts_are_normalized() {
        let mut state = NotificationState::default();
        let low = accepted(state.receive(
            request(Urgency::Low, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        let normal = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        let critical = accepted(state.receive(
            request(Urgency::Critical, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        let explicit = accepted(state.receive(
            request(Urgency::Critical, Timeout::Explicit(Duration::from_secs(2))),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));

        assert_eq!(record(&state, low).timeout, Some(Duration::from_secs(5)));
        assert_eq!(
            record(&state, normal).timeout,
            Some(Duration::from_secs(10))
        );
        assert_eq!(record(&state, critical).timeout, None);
        assert_eq!(
            record(&state, explicit).timeout,
            Some(Duration::from_secs(2))
        );
    }

    #[test]
    fn expiry_uses_the_receipt_deadline() {
        let mut clock = FakeClock::default();
        let mut state = NotificationState::default();
        clock.advance(Duration::from_secs(4));
        let lifecycle = accepted(state.receive(
            request(Urgency::Normal, Timeout::Explicit(Duration::from_secs(3))),
            clock.now(),
            TEST_WALL_CLOCK,
        ));

        assert!(
            state
                .expire(lifecycle, Duration::from_secs(6))
                .effects
                .is_empty()
        );
        let outcome = state.expire(lifecycle, Duration::from_secs(7));
        assert_eq!(outcome.effects.len(), 1);
        assert!(state.records().is_empty());
    }

    #[test]
    fn explicit_zero_is_persistent_without_a_deadline() {
        let mut state = NotificationState::default();
        let lifecycle = accepted(state.receive(
            request(Urgency::Normal, Timeout::Explicit(Duration::ZERO)),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));

        assert_eq!(record(&state, lifecycle).deadline, None);
        assert!(
            state
                .expire(lifecycle, Duration::from_secs(1))
                .effects
                .is_empty()
        );
    }

    #[test]
    fn close_is_idempotent() {
        let mut state = NotificationState::default();
        let lifecycle = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));

        assert_eq!(
            state
                .close(lifecycle, CloseReason::Requested, Duration::ZERO)
                .effects
                .len(),
            1
        );
        assert!(
            state
                .close(lifecycle, CloseReason::Requested, Duration::ZERO)
                .effects
                .is_empty()
        );
    }

    #[test]
    fn stale_generation_cannot_close_a_replacement() {
        let mut state = NotificationState::default();
        let original = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        let mut replacement = request(Urgency::Normal, Timeout::SenderDefault);
        replacement.replaces_id = Some(original.id);
        let current = accepted(state.receive(replacement, Duration::ZERO, TEST_WALL_CLOCK));

        assert!(
            state
                .expire(original, Duration::from_secs(20))
                .effects
                .is_empty()
        );
        assert!(
            state
                .close(original, CloseReason::Requested, Duration::ZERO)
                .effects
                .is_empty()
        );
        assert_eq!(state.records()[0].lifecycle, current);
    }

    #[test]
    fn each_lifecycle_emits_at_most_one_close_effect() {
        let mut state = NotificationState::default();
        let lifecycle = accepted(state.receive(
            request(Urgency::Normal, Timeout::Explicit(Duration::from_secs(1))),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));

        assert_eq!(
            state
                .expire(lifecycle, Duration::from_secs(1))
                .effects
                .len(),
            1
        );
        assert!(
            state
                .close(lifecycle, CloseReason::Requested, Duration::ZERO)
                .effects
                .is_empty()
        );
    }

    #[test]
    fn cap_evicts_the_oldest_normal_before_low() {
        let mut state = NotificationState::default();
        let low = accepted(state.receive(
            request(Urgency::Low, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        let oldest_normal = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        for _ in 2..ACTIVE_CAPACITY {
            let _ = state.receive(
                request(Urgency::Critical, Timeout::SenderDefault),
                Duration::ZERO,
                TEST_WALL_CLOCK,
            );
        }

        let outcome = state.receive(
            request(Urgency::Critical, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        );

        assert_eq!(state.records().len(), ACTIVE_CAPACITY);
        assert!(state.records().iter().any(|record| record.lifecycle == low));
        assert!(
            !state
                .records()
                .iter()
                .any(|record| record.lifecycle == oldest_normal)
        );
        assert_eq!(
            outcome.effects,
            vec![NotificationEffect::Close {
                lifecycle: oldest_normal,
                reason: CloseReason::Undefined,
            }]
        );
    }

    #[test]
    fn all_critical_cap_evicts_oldest_critical_only_for_critical_arrivals() {
        let mut state = NotificationState::default();
        let oldest = accepted(state.receive(
            request(Urgency::Critical, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        for _ in 1..ACTIVE_CAPACITY {
            let _ = state.receive(
                request(Urgency::Critical, Timeout::SenderDefault),
                Duration::ZERO,
                TEST_WALL_CLOCK,
            );
        }

        let rejected = state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        );
        let admitted = state.receive(
            request(Urgency::Critical, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        );

        assert!(rejected.accepted.is_none());
        assert!(rejected.effects.is_empty());
        assert_eq!(admitted.effects.len(), 1);
        assert_eq!(
            admitted.effects[0],
            NotificationEffect::Close {
                lifecycle: oldest,
                reason: CloseReason::Undefined,
            }
        );
    }

    #[test]
    fn next_deadline_selects_the_earliest_active_timeout() {
        let mut state = NotificationState::default();
        let _ = state.receive(
            request(Urgency::Normal, Timeout::Explicit(Duration::from_secs(8))),
            Duration::from_secs(2),
            TEST_WALL_CLOCK,
        );
        let _ = state.receive(
            request(Urgency::Normal, Timeout::Explicit(Duration::from_secs(3))),
            Duration::from_secs(4),
            TEST_WALL_CLOCK,
        );
        let _ = state.receive(
            request(Urgency::Critical, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        );

        assert_eq!(state.next_deadline(), Some(Duration::from_secs(7)));
    }

    #[test]
    fn pausing_expiry_remembers_the_remaining_time_and_clears_the_deadline() {
        let mut state = NotificationState::default();
        let lifecycle = accepted(state.receive(
            request(Urgency::Normal, Timeout::Explicit(Duration::from_secs(10))),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));

        state.pause_expiry(lifecycle, Duration::from_secs(4));

        let record = state
            .records()
            .iter()
            .find(|record| record.lifecycle == lifecycle)
            .expect("the record still exists");
        assert_eq!(record.deadline, None);
        assert_eq!(record.paused_remaining, Some(Duration::from_secs(6)));
        // A sweep long past the original deadline must not remove a paused record.
        let outcome = state.expire(lifecycle, Duration::from_secs(100));
        assert!(outcome.effects.is_empty());
    }

    #[test]
    fn resuming_expiry_restores_the_remaining_time_not_the_full_timeout() {
        let mut state = NotificationState::default();
        let lifecycle = accepted(state.receive(
            request(Urgency::Normal, Timeout::Explicit(Duration::from_secs(10))),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        state.pause_expiry(lifecycle, Duration::from_secs(4));

        state.resume_expiry(lifecycle, Duration::from_secs(9));

        let record = state
            .records()
            .iter()
            .find(|record| record.lifecycle == lifecycle)
            .expect("the record still exists");
        assert_eq!(record.paused_remaining, None);
        // Six seconds were left when paused; resuming at t=9 restores a deadline of 15, not the
        // original ten — the pause genuinely stopped the clock rather than just deferring a check.
        assert_eq!(record.deadline, Some(Duration::from_secs(15)));
    }

    #[test]
    fn the_countdown_fraction_follows_the_deadline_at_the_moment_of_asking() {
        let mut state = NotificationState::default();
        let lifecycle = accepted(state.receive(
            request(Urgency::Normal, Timeout::Explicit(Duration::from_secs(8))),
            Duration::from_secs(4),
            TEST_WALL_CLOCK,
        ));
        let subject = record(&state, lifecycle);

        // Absolute time, never per-frame accumulation: a sparse frame asking late reads the
        // same truth a dense one would, and asking twice at one instant reads it twice.
        assert_eq!(subject.expiry_fraction(Duration::from_secs(4)), Some(1.0));
        assert_eq!(subject.expiry_fraction(Duration::from_secs(6)), Some(0.75));
        assert_eq!(subject.expiry_fraction(Duration::from_secs(10)), Some(0.25));
        // Clamped at both ends: a clock before the receipt cannot overfill the bar, and one
        // past the deadline cannot drain it below empty.
        assert_eq!(subject.expiry_fraction(Duration::ZERO), Some(1.0));
        assert_eq!(subject.expiry_fraction(Duration::from_secs(30)), Some(0.0));
    }

    #[test]
    fn a_paused_countdown_reads_its_frozen_remainder_whatever_the_clock_says() {
        let mut state = NotificationState::default();
        let lifecycle = accepted(state.receive(
            request(Urgency::Normal, Timeout::Explicit(Duration::from_secs(8))),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        state.pause_expiry(lifecycle, Duration::from_secs(2));

        // Frozen at the remainder it had, however long the hover lasts.
        let paused = record(&state, lifecycle);
        assert_eq!(paused.expiry_fraction(Duration::from_secs(2)), Some(0.75));
        assert_eq!(paused.expiry_fraction(Duration::from_secs(60)), Some(0.75));

        // Resuming continues from exactly that fraction rather than starting over.
        state.resume_expiry(lifecycle, Duration::from_secs(60));
        let resumed = record(&state, lifecycle);
        assert_eq!(resumed.expiry_fraction(Duration::from_secs(60)), Some(0.75));
        assert_eq!(resumed.expiry_fraction(Duration::from_secs(62)), Some(0.5));
    }

    #[test]
    fn only_a_critical_persistent_record_wears_a_static_full_bar() {
        let mut state = NotificationState::default();
        let persistent = accepted(state.receive(
            request(Urgency::Normal, Timeout::Explicit(Duration::ZERO)),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        let critical = accepted(state.receive(
            request(Urgency::Critical, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));

        // A record with nothing to count draws nothing — except the message that never leaves
        // on its own, which wears a full static bar as an accent.
        assert_eq!(
            record(&state, persistent).expiry_fraction(Duration::from_secs(5)),
            None
        );
        assert_eq!(
            record(&state, critical).expiry_fraction(Duration::from_secs(5)),
            Some(1.0)
        );
    }

    #[test]
    fn a_replaced_notification_starts_its_countdown_over() {
        let mut state = NotificationState::default();
        let first = accepted(state.receive(
            request(Urgency::Normal, Timeout::Explicit(Duration::from_secs(8))),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        assert_eq!(
            record(&state, first).expiry_fraction(Duration::from_secs(6)),
            Some(0.25)
        );

        let mut replacement = request(Urgency::Normal, Timeout::Explicit(Duration::from_secs(8)));
        replacement.replaces_id = Some(first.id);
        let second = accepted(state.receive(replacement, Duration::from_secs(6), TEST_WALL_CLOCK));

        // Replacement rebuilds the record, so the bar resets to full on its own — nothing
        // special-cases it.
        assert_eq!(
            record(&state, second).expiry_fraction(Duration::from_secs(6)),
            Some(1.0)
        );
    }

    fn deadline_of(state: &NotificationState, lifecycle: LifecycleToken) -> Option<Duration> {
        state
            .records()
            .iter()
            .find(|record| record.lifecycle == lifecycle)
            .expect("the record still exists")
            .deadline
    }

    fn paused_remaining_of(
        state: &NotificationState,
        lifecycle: LifecycleToken,
    ) -> Option<Duration> {
        state
            .records()
            .iter()
            .find(|record| record.lifecycle == lifecycle)
            .expect("the record still exists")
            .paused_remaining
    }

    #[test]
    fn admitting_past_the_visible_cap_pauses_the_queued_records_expiry() {
        let mut state = NotificationState::default();
        let mut lifecycles = Vec::new();
        // One past a full column, whatever the column currently holds. Pinning the literal would
        // make this assert nothing the day the default capacity moves.
        for _ in 0..=DEFAULT_VISIBLE_CARDS {
            lifecycles.push(accepted(state.receive(
                request(Urgency::Normal, Timeout::Explicit(Duration::from_secs(10))),
                Duration::ZERO,
                TEST_WALL_CLOCK,
            )));
        }

        // The last notification could not fit in the visible slots — ported from Noctalia, which
        // freezes exactly this so a queued notification cannot silently expire before it is ever
        // actually shown.
        let queued = lifecycles[DEFAULT_VISIBLE_CARDS];
        assert_eq!(deadline_of(&state, queued), None);
        assert_eq!(
            paused_remaining_of(&state, queued),
            Some(Duration::from_secs(10))
        );
        // A sweep long past the original ten seconds must not remove it while it is still queued.
        let outcome = state.expire(queued, Duration::from_secs(100));
        assert!(outcome.effects.is_empty());
    }

    #[test]
    fn promoting_a_queued_toast_resumes_its_expiry() {
        let mut state = NotificationState::default();
        let mut lifecycles = Vec::new();
        for _ in 0..=DEFAULT_VISIBLE_CARDS {
            lifecycles.push(accepted(state.receive(
                request(Urgency::Normal, Timeout::Explicit(Duration::from_secs(10))),
                Duration::ZERO,
                TEST_WALL_CLOCK,
            )));
        }
        let queued = lifecycles[DEFAULT_VISIBLE_CARDS];

        // Closing one of the visible records frees a slot the queued one is promoted into.
        state.close(
            lifecycles[0],
            CloseReason::Dismissed,
            Duration::from_secs(30),
        );

        assert_eq!(paused_remaining_of(&state, queued), None);
        // It gets its own full ten seconds from the moment it is actually shown, not whatever
        // was left over from when it first arrived thirty seconds earlier.
        assert_eq!(deadline_of(&state, queued), Some(Duration::from_secs(40)));
    }

    #[test]
    fn admission_never_disturbs_an_unrelated_records_own_pause() {
        let mut state = NotificationState::default();
        let hovered = accepted(state.receive(
            request(Urgency::Normal, Timeout::Explicit(Duration::from_secs(10))),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        state.pause_expiry(hovered, Duration::from_secs(2));
        assert_eq!(
            paused_remaining_of(&state, hovered),
            Some(Duration::from_secs(8))
        );

        // An unrelated new arrival goes through the same admission sync path, but the hovered
        // record never moved between visible and pending, so it must be left exactly as it was.
        accepted(state.receive(
            request(Urgency::Normal, Timeout::Explicit(Duration::from_secs(10))),
            Duration::from_secs(3),
            TEST_WALL_CLOCK,
        ));

        assert_eq!(
            paused_remaining_of(&state, hovered),
            Some(Duration::from_secs(8))
        );
        assert_eq!(deadline_of(&state, hovered), None);
    }

    #[test]
    fn pausing_a_persistent_or_already_paused_record_is_a_no_op() {
        let mut state = NotificationState::default();
        let persistent = accepted(state.receive(
            request(Urgency::Critical, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        let paused = accepted(state.receive(
            request(Urgency::Normal, Timeout::Explicit(Duration::from_secs(10))),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));

        state.pause_expiry(persistent, Duration::from_secs(1));
        assert_eq!(
            state
                .records()
                .iter()
                .find(|record| record.lifecycle == persistent)
                .expect("the record still exists")
                .paused_remaining,
            None
        );

        state.pause_expiry(paused, Duration::from_secs(4));
        // Pausing again later must not clobber the remaining time already remembered.
        state.pause_expiry(paused, Duration::from_secs(9));
        assert_eq!(
            state
                .records()
                .iter()
                .find(|record| record.lifecycle == paused)
                .expect("the record still exists")
                .paused_remaining,
            Some(Duration::from_secs(6))
        );
    }

    #[test]
    fn resuming_a_record_that_was_never_paused_is_a_no_op() {
        let mut state = NotificationState::default();
        let lifecycle = accepted(state.receive(
            request(Urgency::Normal, Timeout::Explicit(Duration::from_secs(10))),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));

        state.resume_expiry(lifecycle, Duration::from_secs(4));

        let record = state
            .records()
            .iter()
            .find(|record| record.lifecycle == lifecycle)
            .expect("the record still exists");
        assert_eq!(record.deadline, Some(Duration::from_secs(10)));
    }

    #[test]
    fn removals_keep_toast_membership_free_of_stale_lifecycles() {
        let mut state = NotificationState::default();
        let capacity = state.visible_capacity();
        let mut lifecycles = Vec::new();
        for _ in 0..capacity + 3 {
            lifecycles.push(accepted(state.receive(
                request(Urgency::Normal, Timeout::SenderDefault),
                Duration::ZERO,
                TEST_WALL_CLOCK,
            )));
        }

        let _ = state.close(lifecycles[0], CloseReason::Requested, Duration::ZERO);
        // The one promoted into the gap the close left, so this expires a card on screen. A
        // queued one could not: its clock is frozen precisely so it cannot die unseen.
        let _ = state.expire(lifecycles[capacity], Duration::from_secs(10));

        assert!(!state.toasts.visible().contains(&lifecycles[0]));
        assert!(!state.toasts.visible().contains(&lifecycles[capacity]));
        assert!(!state.toasts.pending().contains(&lifecycles[capacity]));
        assert!(state.toasts.visible().len() <= capacity);
        assert!(state.toasts.pending().len() <= PENDING_CAPACITY);
    }

    #[test]
    fn active_cap_eviction_removes_its_toast_token() {
        let mut state = NotificationState::default();
        let evicted = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        for _ in 1..ACTIVE_CAPACITY {
            let _ = state.receive(
                request(Urgency::Critical, Timeout::SenderDefault),
                Duration::ZERO,
                TEST_WALL_CLOCK,
            );
        }

        let incoming = accepted(state.receive(
            request(Urgency::Critical, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));

        assert!(!state.toasts.visible().contains(&evicted));
        assert!(!state.toasts.pending().contains(&evicted));
        let members: Vec<_> = state
            .toasts
            .visible()
            .iter()
            .chain(state.toasts.pending())
            .collect();
        assert_eq!(
            members.iter().filter(|token| ***token == incoming).count(),
            1
        );
        assert!(state.toasts.visible().len() <= DEFAULT_VISIBLE_CARDS);
        assert!(state.toasts.pending().len() <= 50);
    }

    #[test]
    fn dnd_suppresses_new_noncritical_toasts_without_backfill() {
        let mut state = NotificationState::default();
        state.set_dnd_enabled(true, Duration::ZERO);

        let low = accepted(state.receive(
            request(Urgency::Low, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        let normal = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        let critical = accepted(state.receive(
            request(Urgency::Critical, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        state.set_dnd_enabled(false, Duration::ZERO);

        assert!(!state.dnd_enabled());
        assert_eq!(state.visible_toasts(), &[critical]);
        assert!(!state.toasts.pending().contains(&low));
        assert!(!state.toasts.pending().contains(&normal));
        assert_eq!(
            state
                .history()
                .iter()
                .map(|record| record.id)
                .collect::<Vec<_>>(),
            vec![critical.id, normal.id, low.id]
        );
    }

    fn paused_remaining(state: &NotificationState, lifecycle: LifecycleToken) -> Option<Duration> {
        state
            .records
            .iter()
            .find(|record| record.lifecycle == lifecycle)
            .and_then(|record| record.paused_remaining)
    }

    fn deadline(state: &NotificationState, lifecycle: LifecycleToken) -> Option<Duration> {
        state
            .records
            .iter()
            .find(|record| record.lifecycle == lifecycle)
            .and_then(|record| record.deadline)
    }

    #[test]
    fn the_newest_toast_is_always_at_the_top_of_the_column() {
        let mut state = NotificationState::default();
        let mut arrivals = Vec::new();
        for turn in 0..state.visible_capacity() {
            arrivals.push(accepted(state.receive(
                request(Urgency::Normal, Timeout::SenderDefault),
                Duration::from_millis(turn as u64),
                TEST_WALL_CLOCK,
            )));
            // Checked after every single arrival, not only at the end: the point is that the
            // one that just landed is the one the user's eye goes to.
            assert_eq!(
                state.visible_toasts().first(),
                arrivals.last(),
                "after {} arrivals",
                arrivals.len()
            );
        }

        // And the whole column reads newest to oldest, top to bottom.
        arrivals.reverse();
        assert_eq!(state.visible_toasts(), arrivals);
    }

    #[test]
    fn enabling_dnd_clears_the_column_as_well_as_the_queue() {
        let mut state = NotificationState::default();
        for _ in 0..5 {
            accepted(state.receive(
                request(Urgency::Normal, Timeout::SenderDefault),
                Duration::ZERO,
                TEST_WALL_CLOCK,
            ));
        }
        let pending_normal = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        let pending_critical = accepted(state.receive(
            request(Urgency::Critical, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));

        state.set_dnd_enabled(true, Duration::ZERO);

        // Silence means silence: a normal card already on screen is exactly as unwanted as the
        // one that would have arrived a second later. Leaving the column standing would make
        // turning it on look like it did nothing.
        assert_eq!(state.visible_toasts(), vec![pending_critical]);
        assert!(state.toasts.pending().is_empty());
        assert!(!state.toasts.visible().contains(&pending_normal));
    }

    #[test]
    fn a_toast_dnd_drops_from_the_queue_gets_its_clock_back() {
        let mut state = NotificationState::default();
        for _ in 0..DEFAULT_VISIBLE_CARDS {
            accepted(state.receive(
                request(Urgency::Normal, Timeout::SenderDefault),
                Duration::ZERO,
                TEST_WALL_CLOCK,
            ));
        }
        // Queued behind a full column, so its expiry is frozen rather than running unseen.
        let queued = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        assert!(paused_remaining(&state, queued).is_some());

        state.set_dnd_enabled(true, Duration::ZERO);

        // Nothing is left to ever thaw it, so leaving it frozen would keep it unread forever.
        assert!(paused_remaining(&state, queued).is_none());
        assert!(deadline(&state, queued).is_some());
    }

    #[test]
    fn replacement_promotes_one_history_entry_and_makes_it_unread() {
        let mut state = NotificationState::default();
        let first = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        let second = accepted(state.receive(
            request(Urgency::Low, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        // Opening the center is the only thing that marks history read, so the test uses it
        // rather than a helper that exists for nobody else.
        state.open_center(Duration::ZERO);
        let mut replacement = request(Urgency::Critical, Timeout::SenderDefault);
        replacement.replaces_id = Some(first.id);
        replacement.summary = "updated".into();

        let replaced =
            accepted(state.receive(replacement, Duration::from_secs(1), TEST_WALL_CLOCK));

        assert_eq!(state.history().len(), 2);
        assert_eq!(state.history()[0].id, first.id);
        assert_eq!(state.history()[0].summary, "updated");
        assert!(state.history()[0].unread);
        assert_eq!(state.history()[1].id, second.id);
        assert!(!state.history()[1].unread);
        assert_eq!(replaced.id, first.id);
    }

    #[test]
    fn dnd_replacement_updates_history_without_admitting_a_noncritical_toast() {
        let mut state = NotificationState::default();
        let original = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        state.set_dnd_enabled(true, Duration::ZERO);
        let mut replacement = request(Urgency::Low, Timeout::SenderDefault);
        replacement.replaces_id = Some(original.id);
        replacement.summary = "quiet update".into();

        let replaced =
            accepted(state.receive(replacement, Duration::from_secs(1), TEST_WALL_CLOCK));

        assert_eq!(replaced.id, original.id);
        assert!(state.visible_toasts().is_empty());
        assert!(state.toasts.pending().is_empty());
        assert_eq!(state.history().len(), 1);
        assert_eq!(state.history()[0].summary, "quiet update");
        assert!(state.history()[0].unread);
    }

    #[test]
    fn clearing_history_does_not_change_active_toasts_deadlines_or_close_effects() {
        let mut state = NotificationState::default();
        let first = accepted(state.receive(
            request(Urgency::Normal, Timeout::Explicit(Duration::from_secs(3))),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        let second = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        let visible = state.visible_toasts().to_vec();
        let pending = state.toasts.pending().to_vec();
        let deadline = state.next_deadline();

        state.clear_history();

        assert!(state.history().is_empty());
        assert_eq!(state.records().len(), 2);
        assert_eq!(state.visible_toasts(), visible);
        assert_eq!(state.toasts.pending(), pending);
        assert_eq!(state.next_deadline(), deadline);
        assert_eq!(
            state.expire(first, Duration::from_secs(3)).effects,
            vec![NotificationEffect::Close {
                lifecycle: first,
                reason: CloseReason::Expired,
            }]
        );
        assert!(
            state
                .records()
                .iter()
                .any(|record| record.lifecycle == second)
        );
    }

    #[test]
    fn history_retains_expired_dismissed_and_evicted_notifications() {
        let mut state = NotificationState::default();
        let dismissed = accepted(state.receive(
            request(Urgency::Normal, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        let expired = accepted(state.receive(
            request(Urgency::Normal, Timeout::Explicit(Duration::from_secs(1))),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        ));
        let _ = state.close(dismissed, CloseReason::Dismissed, Duration::ZERO);
        let _ = state.expire(expired, Duration::from_secs(1));
        let mut evicted = None;
        for _ in 0..ACTIVE_CAPACITY {
            let lifecycle = accepted(state.receive(
                request(Urgency::Normal, Timeout::SenderDefault),
                Duration::ZERO,
                TEST_WALL_CLOCK,
            ));
            evicted.get_or_insert(lifecycle);
        }
        let evicted = evicted.expect("active capacity loop always receives a notification");
        let _ = state.receive(
            request(Urgency::Critical, Timeout::SenderDefault),
            Duration::ZERO,
            TEST_WALL_CLOCK,
        );

        assert!(
            state
                .history()
                .iter()
                .any(|record| record.id == dismissed.id)
        );
        assert!(state.history().iter().any(|record| record.id == expired.id));
        assert!(state.history().iter().any(|record| record.id == evicted.id));
        assert!(
            !state
                .records()
                .iter()
                .any(|record| record.lifecycle == evicted)
        );
    }

    fn record(state: &NotificationState, lifecycle: LifecycleToken) -> &NotificationRecord {
        state
            .records()
            .iter()
            .find(|record| record.lifecycle == lifecycle)
            .expect("accepted lifecycle should remain active")
    }
}
