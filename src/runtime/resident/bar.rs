//! The status bar's hosting half of the resident runtime.
//!
//! The bar shares the notification runtime's process, event loop, and Wayland connection, but
//! everything that exists only to put modules on a bar lives here: workspace reconciliation,
//! the system readings the modules draw, the bar surfaces themselves, and what a press or a
//! wheel on them means. `mod.rs` keeps the loop, the shared input callbacks, and everything
//! notifications own; it calls across through `pub(super)` seams and nothing else.

// Named rather than glob-imported. The `use super::*` that stood here pulled the parent's
// whole namespace in, and most of what came through it was not the parent's at all —
// platform types, the bar's own model, Wayland — reached through the runtime because the
// glob made that free. They come from where they live now, and what is left against super
// is the real coupling: the items this file shares with the impl it continues.
use super::{
    ICON_FALLBACK, LAYER_BOTTOM, PointerFocus, ResidentRuntime, cursor_shape_for_hover,
    focused_connector_name, scaled_rect, wall_clock_seconds,
};
use crate::features::bar::layout::{BarColors, BarIntent, BarLayout, BarZone, value_measure_style};
use crate::features::bar::model::{IndicatorState, ModuleContent, ModuleId};
use crate::features::bar::modules as bar_modules;
use crate::features::controlcenter::model::Quick;
use crate::features::notifications::card::CardColors;
use crate::platform::audio;
use crate::platform::audio::{AudioEvents, AudioState};
use crate::platform::audio_worker::{
    AudioRequest, AudioSnapshotDemand, AudioSnapshotResult, AudioSnapshotWorker,
};
use crate::platform::backlight;
use crate::platform::backlight_worker::{
    BacklightRequest, BacklightSnapshotDemand, BacklightSnapshotResult, BacklightSnapshotWorker,
};
use crate::platform::battery;
use crate::platform::hyprland_ipc;
#[cfg(test)]
use crate::platform::hyprland_ipc::SocketPaths;
use crate::platform::hyprland_ipc::{EventStream, HyprEvent};
use crate::platform::hyprland_snapshot_worker::{
    DispatchDemand, HyprlandSnapshot, HyprlandSnapshotWorker, SnapshotDemand, SnapshotKind,
};
use crate::platform::icon_worker::{Admission, IconBitmapKey, IconRequest};
use crate::platform::process;
use crate::platform::retry::ServiceRetry;
use crate::platform::system_bus::SystemBus;
use crate::platform::system_services;
use crate::platform::system_services_worker::{Demand as ServicesDemand, RadioAction};
use crate::platform::tray;
use crate::platform::tray::TrayItem;
use crate::platform::tray_watcher::TrayWatcher;
use crate::platform::tray_worker::{TraySnapshotRequest, TrayWorker};
use crate::platform::wayland::{
    add_listener, compositor_create_surface, layer_set_anchor, layer_set_exclusive_zone,
    layer_set_keyboard_interactivity, layer_set_margin, layer_set_size, layer_shell_get_surface,
    surface_commit, surface_set_buffer_scale, wl_surface,
};
use crate::render::{RenderIcon, RenderScene};
use crate::runtime::bar::{BAR_ANCHOR, Bar, Bars, FocusAdoption, bar_exclusive_zone, bar_size};
use crate::runtime::layer_surface::{FramePrep, LayerSurface, prepare_frame};
use crate::runtime::surface_scale::SurfaceScale;
use crate::shared::ui::{FontStack, IconGlyph, Rect, TextStyle};
use std::collections::HashMap;
use std::ffi::c_void;
use std::time::{Duration, Instant};

/// Distinct measured strings kept before the width cache starts over.
const VALUE_WIDTH_CACHE_LIMIT: usize = 4096;

const HYPR_RETRY_INTERVAL: Duration = Duration::from_secs(2);

/// How long to wait before restarting a dropped audio subscription.
const AUDIO_RETRY_INTERVAL: Duration = Duration::from_secs(5);

/// How long to wait before re-probing `/sys/class/backlight` once it reads absent (desktops).
const BACKLIGHT_ABSENT_POLL_INTERVAL: Duration = Duration::from_secs(60);

/// How well this shell can hear the sound server.
///
/// Three states rather than two, because the middle one existed and said nothing. When the
/// session manager does not answer, `AudioEvents::start` falls back to watching a helper process
/// and returns successfully — so a shell running on the fallback looked exactly like one running
/// on WirePlumber, to the log and to anybody reading it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AudioHealth {
    /// Subscribed to the session manager, which is what this shell wants.
    Full,
    /// The session manager did not answer and a helper process is being watched instead.
    Degraded,
    /// Neither answered. The bar keeps everything but its volume.
    Absent,
}

/// What this shell is actually listening to, whatever it asked for.
fn audio_health(events: Option<&AudioEvents>) -> AudioHealth {
    match events {
        Some(AudioEvents::Watched(_)) => AudioHealth::Full,
        Some(AudioEvents::Subscribed(_)) => AudioHealth::Degraded,
        Some(AudioEvents::Preparing(..) | AudioEvents::Ended) | None => AudioHealth::Absent,
    }
}

/// What a change in that is worth saying, if anything.
///
/// Silence while nothing changes, so a retry every five seconds does not become a stream — and
/// a stream is what people learn to filter out. Silence too for a shell that has been fully
/// connected from the start: this log is deliberately not a record of the shell doing its job.
fn audio_news(now: AudioHealth, reported: AudioHealth) -> Option<AudioHealth> {
    (now != reported).then_some(now)
}

/// How far one notch of the wheel moves a level on the bar. One percent per notch, matching the
/// reference: fine enough to land exactly where you meant, and a wheel's own repeat rate
/// supplies the speed.
pub(super) const VOLUME_STEP: i32 = 1;

/// And how far one notch moves the screen's brightness. The same one, so one wheel behaves the
/// same wherever on the bar it is used.
const BRIGHTNESS_STEP: i32 = 1;

/// How often the kernel's CPU and memory counters are sampled.
///
/// One second is the shortest interval that still produces a meaningful CPU delta, and it is the
/// interval the reading is understood to describe — a slower sample would average away exactly
/// the short bursts a load module exists to show.
const STATS_INTERVAL: Duration = Duration::from_secs(1);
/// How many sampler turns pass between full reads of the tray. Thirty seconds: long enough that
/// the cost of a read stops mattering, short enough that an application which changed its icon
/// without saying so is wrong for a moment rather than for the session.
pub(super) const TRAY_RECONCILE_TICKS: u32 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WorkspaceEventRoute {
    Full,
    MonitorsOnly,
    EventLocal,
}

pub(super) fn workspace_event_route(events: &[HyprEvent]) -> WorkspaceEventRoute {
    // A focus change re-reads state exactly as it did when its event carried no payload: the
    // address it carries now is for matching titles, not a reason to stop refreshing.
    if events.iter().any(|event| {
        matches!(
            event,
            HyprEvent::StateChanged | HyprEvent::ActiveClient { .. }
        )
    }) {
        WorkspaceEventRoute::Full
    } else if events
        .iter()
        .any(|event| matches!(event, HyprEvent::WorkspaceChanged))
    {
        WorkspaceEventRoute::MonitorsOnly
    } else {
        WorkspaceEventRoute::EventLocal
    }
}

pub(super) struct FocusBatch {
    pub(super) latest: HashMap<String, i32>,
    pub(super) focused_output: Option<String>,
}

pub(super) fn collect_focus_batch(events: &[HyprEvent]) -> FocusBatch {
    let mut latest = HashMap::new();
    let mut focused_output = None;
    for event in events {
        if let HyprEvent::FocusedWorkspace { output, workspace } = event {
            latest.insert(output.clone(), *workspace);
            focused_output = Some(output.clone());
        }
    }
    FocusBatch {
        latest,
        focused_output,
    }
}

pub(super) fn focus_requires_reconciliation(
    adoptions: impl IntoIterator<Item = FocusAdoption>,
) -> bool {
    adoptions
        .into_iter()
        .any(|adoption| adoption == FocusAdoption::NeedsReconciliation)
}

/// The level a wheel gesture asks for, saturating at both ends.
///
/// Saturating rather than wrapping: a wheel at zero must not jump to full, which is the one
/// mistake in a volume control that is heard rather than seen.
pub(super) fn stepped_volume(current: u8, notches: i32) -> u8 {
    i32::from(current)
        .saturating_add(notches.saturating_mul(VOLUME_STEP))
        .clamp(0, 100) as u8
}

pub(super) fn snapshot_matches_connection(
    snapshot: &HyprlandSnapshot,
    connection_epoch: u64,
) -> bool {
    snapshot.connection_epoch == connection_epoch
}

fn output_name_in(outputs: &[super::NamedOutput], output_global: u32) -> &str {
    outputs
        .iter()
        .find(|output| output.global == output_global)
        .map(|output| output.name.as_str())
        .unwrap_or("")
}

impl ResidentRuntime {
    /// Opens the event stream and takes an initial reading. Without a compositor this leaves the
    /// workspace module empty and touches nothing else.
    pub(super) fn connect_compositor(&mut self) {
        let Some(paths) = self.hypr_sockets.clone() else {
            self.log.state(
                "bar.compositor",
                "no compositor socket; the bar keeps its clock and indicator",
            );
            return;
        };
        self.hypr_retry_at = Instant::now() + HYPR_RETRY_INTERVAL;
        self.hypr_events = EventStream::connect(&paths);
        if self.hypr_events.is_some() {
            self.log
                .state("bar.compositor", "connected to the compositor event stream");
            // The worker comes up before the first reading is asked for, so that reading goes
            // to it rather than being taken on this thread. A start that fails still leaves the
            // demand queued, and recovery hands it over once a later attempt succeeds.
            self.ensure_hypr_worker(self.now());
            self.refresh_workspaces();
        }
    }

    /// Starts the snapshot worker if it is missing, and hands it whatever the resident thread
    /// queued while it was gone.
    ///
    /// Reconnecting is not enough on its own: the demand that reconnection raises is parked in
    /// `pending_hypr_demand` while there is nobody to take it, and only a worker drains that.
    fn ensure_hypr_worker(&mut self, now: Duration) {
        if self.hypr_worker.is_some() {
            return;
        }
        match self.create_hypr_worker() {
            Ok(worker) => {
                self.hypr_worker = Some(worker);
                self.hypr_worker_retry.healthy();
                if let Some(demand) = self.pending_hypr_demand.take() {
                    self.submit_hypr_demand(demand);
                }
                if let Some(dispatch) = self.pending_hypr_dispatch.take() {
                    self.submit_hypr_dispatch(dispatch);
                }
            }
            Err(error) => {
                self.hypr_worker_retry.failed(now);
                self.log.error(
                    "bar.compositor",
                    &format!("snapshot worker unavailable; retrying: {error}"),
                );
            }
        }
    }

    /// Restarts a worker that failed to start, no more often than the backoff allows.
    ///
    /// This is the only path back. The compositor retry cannot serve as one, because it returns
    /// early while the event stream is connected — which is exactly the state a failed worker
    /// start leaves behind.
    pub(super) fn retry_hypr_worker(&mut self, now: Duration) {
        if self.hypr_worker_retry.is_due(now) {
            self.hypr_worker_retry.cancel();
            self.ensure_hypr_worker(now);
        }
    }

    /// Records that a reading came back unanswered, so it is asked for again.
    ///
    /// Without this a transient request failure leaves the bar showing the workspaces it had
    /// before, with nothing scheduled to correct them: the event stream stays connected, so no
    /// further event need ever arrive to trigger another read.
    ///
    /// Urgency is deliberately not recovered. It is a hint the bar can afford to miss, and the
    /// address it would re-ask about belongs to an event already gone.
    fn owe_snapshot_recovery(&mut self, kind: SnapshotKind, now: Duration) {
        if kind == SnapshotKind::Urgent {
            return;
        }
        // Two failures owe the wider of the two readings, never the narrower.
        let owed = if kind == SnapshotKind::Full
            || self.pending_hypr_recovery == Some(SnapshotKind::Full)
        {
            SnapshotKind::Full
        } else {
            SnapshotKind::Monitors
        };
        self.pending_hypr_recovery = Some(owed);
        self.hypr_snapshot_retry.failed(now);
    }

    /// Clears the debt a reading that arrived actually settles.
    ///
    /// A monitors reading does not settle a full one: it never asked for the workspaces the full
    /// reading owes, so treating it as an answer would strand them.
    fn settle_snapshot_recovery(&mut self, kind: SnapshotKind) {
        let settled = matches!(
            (kind, self.pending_hypr_recovery),
            (_, None)
                | (SnapshotKind::Full, _)
                | (SnapshotKind::Monitors, Some(SnapshotKind::Monitors))
        );
        if settled {
            self.pending_hypr_recovery = None;
            self.hypr_snapshot_retry.healthy();
        }
    }

    /// Re-asks for an unanswered reading, no more often than the backoff allows.
    pub(super) fn retry_hypr_snapshot(&mut self, now: Duration) {
        if !self.hypr_snapshot_retry.is_due(now) {
            return;
        }
        self.hypr_snapshot_retry.cancel();
        match self.pending_hypr_recovery {
            Some(SnapshotKind::Full) => self.refresh_workspaces(),
            Some(SnapshotKind::Monitors) => self.refresh_monitor_focus(),
            _ => {}
        }
    }

    fn create_hypr_worker(&mut self) -> Result<HyprlandSnapshotWorker, String> {
        #[cfg(test)]
        if let Some(start) = self.hypr_worker_start.as_mut() {
            return start();
        }
        HyprlandSnapshotWorker::new()
    }

    /// Redraws the bars while a pill is still changing width.
    ///
    /// Marked dirty rather than rendered directly: pacing decides whether this frame is one the
    /// compositor is ready for, and a movement that drew regardless would be one that queues
    /// frames nobody asked for on a surface that has not finished the last.
    /// Draws whatever is still moving.
    ///
    /// Marked dirty rather than rendered directly: pacing decides whether this frame is one the
    /// compositor is ready for, and a movement that drew regardless would queue frames nobody
    /// asked for on a surface that has not finished the last.
    pub(super) fn advance_bar_motion(&mut self) {
        let now = self.now();
        let outputs = &self.outputs;
        self.bars
            .mark_moving_outputs_dirty(now, |global| output_name_in(outputs, global));
        if self.toast_column_owes_a_frame() {
            self.toasts.mark_all_dirty();
        }
        if self.center_opening_remaining().is_some() {
            self.center.pacing.mark_dirty();
        }
        if self.wallpaper_fade_remaining().is_some() {
            self.wallpapers.mark_all_dirty();
        } else if self.wallpaper_fade.take().is_some() {
            // One final settled frame at progress = 1.0 with only the arriving picture,
            // so every output unpins and retires the leaving GPU texture.
            self.wallpapers.mark_all_dirty();
        }
        self.try_render();
    }

    /// Retries a dropped stream on a bounded interval, so a compositor restart brings the
    /// workspaces back without restarting Rhyven.
    pub(super) fn retry_compositor(&mut self) {
        if self.hypr_events.is_some() {
            return;
        }
        if Instant::now() < self.hypr_retry_at {
            return;
        }
        // A restarted compositor listens in a fresh instance directory, so reconnecting to the
        // remembered paths would wait forever. The remembered paths only stand while nothing
        // fresher resolves.
        if let Some(fresh) = (self.hypr_resolve)() {
            self.hypr_sockets = Some(fresh);
        }
        // Nothing resolved, at startup or since. This used to return before resolving whenever
        // nothing had ever resolved — so a shell started before the compositor's socket would
        // accept a connection had no workspaces and no window title for the rest of the
        // session, while a compositor that *restarted* was followed perfectly well. Paced like
        // any other miss; the next look is a turn away, not a restart away.
        let Some(_) = self.hypr_sockets.as_ref() else {
            self.hypr_retry_at = Instant::now() + HYPR_RETRY_INTERVAL;
            return;
        };
        self.connect_compositor();
    }

    /// Restarts a dropped audio subscription, no more often than the backoff allows.
    ///
    /// The bound matters more here than for the compositor socket: a missing `pactl` fails by
    /// failing to spawn, and retrying that every loop turn would fork a process per Wayland event.
    pub(super) fn retry_audio(&mut self) {
        if self.audio_events.is_none() && Instant::now() >= self.audio_retry_at {
            self.audio_retry_at = Instant::now() + AUDIO_RETRY_INTERVAL;
            self.connect_audio();
        }
        self.retry_audio_worker(self.now());
    }

    /// Most events are only a trigger — the state itself always comes from a request, because
    /// the event payloads do not say which output a workspace belongs to. `Urgent` is the one
    /// exception: it carries the one fact (a client address) no request-driven refresh can
    /// recover on its own, so it gets its own resolution step. Refresh runs first, so an urgent
    /// client resolved in the same batch sees already-current focus state.
    pub(super) fn drain_compositor_events(&mut self) {
        let drained = self
            .hypr_events
            .as_mut()
            .map(EventStream::drain)
            .unwrap_or(None);
        match drained {
            Some(events) if events.is_empty() => {}
            Some(events) => self.handle_compositor_events(&events),
            // The stream ended, most likely because the compositor restarted.
            None => {
                self.hypr_connection_epoch = self.hypr_connection_epoch.wrapping_add(1);
                self.hypr_events = None;
                self.hypr_retry_at = Instant::now() + HYPR_RETRY_INTERVAL;
                // Reconnecting asks for everything again, so a debt owed by the connection that
                // just ended would only duplicate that.
                self.pending_hypr_recovery = None;
                self.hypr_snapshot_retry.healthy();
                self.log.state(
                    "bar.compositor",
                    "lost the compositor event stream; workspaces are empty until it returns",
                );
                if self.bars.clear_workspaces() {
                    self.bars.mark_workspaces_dirty();
                    self.try_render();
                }
            }
        }
    }

    /// Dispatches one drained batch. Refresh runs first — at most once, regardless of how many
    /// `StateChanged` events landed in the batch — so an urgent client resolved afterward sees
    /// already-current focus state.
    pub(super) fn handle_compositor_events(&mut self, events: &[HyprEvent]) {
        // The focused window's title, applied whatever else the batch carries: a focus change
        // both re-reads workspaces and renames the row, and neither half waits for the other.
        if self.adopt_window_titles(events) {
            self.bars.mark_all_dirty();
        }
        match workspace_event_route(events) {
            WorkspaceEventRoute::Full => self.refresh_workspaces(),
            WorkspaceEventRoute::MonitorsOnly => self.refresh_monitor_focus(),
            WorkspaceEventRoute::EventLocal => {
                let batch = collect_focus_batch(events);
                self.hypr_focus_epoch = self.hypr_focus_epoch.wrapping_add(1);
                for (output, workspace) in &batch.latest {
                    self.latest_focus
                        .insert(output.clone(), (*workspace, self.hypr_focus_epoch));
                }
                self.latest_focused_output = batch
                    .focused_output
                    .clone()
                    .map(|output| (output, self.hypr_focus_epoch));
                let mut changed = false;
                let mut adoptions = Vec::with_capacity(batch.latest.len());
                for (output, workspace) in &batch.latest {
                    let adoption = self.bars.adopt_focus_event(
                        output,
                        *workspace,
                        batch.focused_output.as_deref(),
                        self.now(),
                    );
                    changed |= adoption == FocusAdoption::Changed;
                    adoptions.push(adoption);
                }
                if changed {
                    let outputs = &self.outputs;
                    self.bars.mark_pending_workspace_outputs_dirty(
                        |global| output_name_in(outputs, global),
                        true,
                    );
                    self.try_render();
                }
                if focus_requires_reconciliation(adoptions) {
                    self.log.state(
                        "bar.compositor",
                        "focus event did not match cached workspaces; authoritative reconciliation needed",
                    );
                    self.refresh_workspaces();
                }
            }
        }
        for event in events {
            if let HyprEvent::Urgent { address } = event {
                self.handle_urgent(address);
            }
        }
    }

    /// Resolves one urgent client to its workspace via `j/clients`. The event's address rides
    /// the demand — and comes back with the snapshot — so the resolution answers for exactly
    /// this event, and every urgent event coalesced before the snapshot runs still resolves. A
    /// missing socket, a failed or timed-out request, or an address `j/clients` doesn't report
    /// all degrade to doing nothing — urgency is a hint the bar can afford to miss, not a fact
    /// anything else depends on.
    fn handle_urgent(&mut self, address: &str) {
        let Some(paths) = self.hypr_sockets.clone() else {
            return;
        };
        let mut demand = SnapshotDemand::urgent(self.hypr_focus_epoch, address.to_owned());
        demand.connection_epoch = self.hypr_connection_epoch;
        demand.paths = paths;
        self.submit_hypr_demand(demand);
    }

    fn submit_hypr_demand(&mut self, demand: SnapshotDemand) {
        match self.pending_hypr_demand.as_mut() {
            Some(pending) => pending.merge(demand),
            None => self.pending_hypr_demand = Some(demand),
        }
        let Some(worker) = self.hypr_worker.as_ref() else {
            return;
        };
        let Some(demand) = self.pending_hypr_demand.take() else {
            return;
        };
        if !worker.submit(demand.clone()) {
            self.pending_hypr_demand = Some(demand);
        }
    }

    fn refresh_monitor_focus(&mut self) {
        let Some(paths) = self.hypr_sockets.clone() else {
            return;
        };
        let mut demand = SnapshotDemand::monitors(self.hypr_focus_epoch);
        demand.connection_epoch = self.hypr_connection_epoch;
        demand.paths = paths;
        self.hypr_focus_epoch = demand.epoch;
        self.submit_hypr_demand(demand);
    }

    /// Takes what a batch of events says about the focused window's name, and answers whether
    /// the row changed for it.
    ///
    /// Three events feed one answer. A focus change carries the new title and the new address; a
    /// title changing in place carries an address, and only the one holding focus is worth
    /// repainting a bar for — every other window renames itself off-screen all day.
    fn adopt_window_titles(&mut self, events: &[HyprEvent]) -> bool {
        // Hyprland announces every focus change and rename whether or not this bar shows them.
        // Without the module on any lane, adopting one is storing a string so a redraw can draw
        // nothing with it — so the events are dropped here, before they can claim a change.
        if !self
            .bar_config
            .shows(crate::features::bar::model::ModuleId::WindowTitle)
        {
            return false;
        }
        let mut changed = false;
        for event in events {
            match event {
                HyprEvent::ActiveWindow { title } => {
                    let title = (!title.is_empty()).then(|| title.clone());
                    changed |= self.window_title != title;
                    self.window_title = title;
                }
                HyprEvent::ActiveClient { address } => {
                    self.focused_client = (!address.is_empty()).then(|| address.clone());
                }
                HyprEvent::WindowTitle { address, title }
                    if self.focused_client.as_deref() == Some(address.as_str()) =>
                {
                    let title = (!title.is_empty()).then(|| title.clone());
                    changed |= self.window_title != title;
                    self.window_title = title;
                }
                _ => {}
            }
        }
        changed
    }

    fn refresh_workspaces(&mut self) {
        let Some(paths) = self.hypr_sockets.clone() else {
            return;
        };
        let mut demand = SnapshotDemand::full(self.hypr_focus_epoch);
        demand.connection_epoch = self.hypr_connection_epoch;
        demand.paths = paths;
        self.submit_hypr_demand(demand);
    }

    fn replay_latest_focus(&mut self, snapshot_epoch: u64) -> bool {
        self.latest_focus
            .retain(|_, (_, epoch)| *epoch > snapshot_epoch);
        if self
            .latest_focused_output
            .as_ref()
            .is_some_and(|(_, epoch)| *epoch <= snapshot_epoch)
        {
            self.latest_focused_output = None;
        }
        let focused_output = self
            .latest_focused_output
            .as_ref()
            .map(|(output, _)| output.as_str());
        let mut changed = false;
        for (output, (workspace, _epoch)) in &self.latest_focus {
            changed |= self
                .bars
                .adopt_focus_event(output, *workspace, focused_output, self.now())
                == FocusAdoption::Changed;
        }
        changed
    }

    pub(super) fn drain_hypr_snapshots(&mut self) {
        let snapshots = self
            .hypr_worker
            .as_ref()
            .map(HyprlandSnapshotWorker::drain)
            .unwrap_or_default();
        if let Some(demand) = self.pending_hypr_demand.take() {
            self.submit_hypr_demand(demand);
        }
        if let Some(dispatch) = self.pending_hypr_dispatch.take() {
            self.submit_hypr_dispatch(dispatch);
        }
        for snapshot in snapshots {
            if !snapshot_matches_connection(&snapshot, self.hypr_connection_epoch) {
                continue;
            }
            if snapshot.failed {
                self.owe_snapshot_recovery(snapshot.kind, self.now());
                continue;
            }
            self.settle_snapshot_recovery(snapshot.kind);
            // Resolved against the addresses that rode this snapshot's own demand, so a stale
            // snapshot can never answer for events that arrived after it was requested.
            if let Some(clients) = snapshot.clients.as_deref()
                && self
                    .bars
                    .resolve_urgent(&hyprland_ipc::resolve_urgent_workspaces(
                        clients,
                        &snapshot.urgent_addresses,
                    ))
            {
                let outputs = &self.outputs;
                self.bars.mark_pending_workspace_outputs_dirty(
                    |global| output_name_in(outputs, global),
                    false,
                );
                self.try_render();
            }
            if let (Some(workspaces), Some(monitors)) =
                (snapshot.workspaces.as_deref(), snapshot.monitors.as_deref())
            {
                let focused = focused_connector_name(monitors);
                let changed = self.bars.adopt_workspaces(
                    workspaces,
                    monitors,
                    focused.as_deref(),
                    self.now(),
                );
                self.hypr_json = Some(monitors.to_owned());
                self.resolve_presentation();
                let replayed = self.replay_latest_focus(snapshot.epoch);
                if changed || replayed {
                    let outputs = &self.outputs;
                    self.bars.mark_pending_workspace_outputs_dirty(
                        |global| output_name_in(outputs, global),
                        false,
                    );
                    self.try_render();
                }
            } else if let Some(monitors) = snapshot.monitors.as_deref() {
                let focused = focused_connector_name(monitors);
                let adoption =
                    self.bars
                        .adopt_monitor_focus(monitors, focused.as_deref(), self.now());
                self.hypr_json = Some(monitors.to_owned());
                self.resolve_presentation();
                if adoption == FocusAdoption::NeedsReconciliation {
                    self.refresh_workspaces();
                }
                let replayed = self.replay_latest_focus(snapshot.epoch);
                if adoption == FocusAdoption::Changed || replayed {
                    let outputs = &self.outputs;
                    self.bars.mark_pending_workspace_outputs_dirty(
                        |global| output_name_in(outputs, global),
                        false,
                    );
                    self.try_render();
                }
            }
        }
    }

    /// Redraws the bars only when the displayed minute actually changed, then rearms for the
    /// next boundary. A wake that lands inside the same minute costs one comparison.
    pub(super) fn advance_clock(&mut self) {
        let now = wall_clock_seconds();
        if self.bars.tick_clock(now) {
            self.bars.mark_all_dirty();
            self.try_render();
        }
        // Rearmed after the redraw, not before: the wait is measured from the boundary this
        // reading landed on, and drawing is what proves the reading was used.
        let monotonic = self.now();
        let outcome = self.clock.arm(monotonic, Bars::next_clock_wait(now));
        self.note_timer("bar.clock", outcome);
    }

    /// Samples the kernel's CPU and memory counters, redrawing only when a displayed percentage
    /// actually moved, then rearms. An idle machine wakes every second and repaints none of them.
    pub(super) fn advance_stats(&mut self) {
        let now = self.now();
        if self.bar_config.shows(ModuleId::Backlight)
            && self.backlight_next_sample_at.is_none_or(|due| now >= due)
        {
            self.request_backlight_snapshot();
        }
        // Each reading is gathered only while some lane shows it. These five feed the bar's own
        // modules and nothing else in this process, so a file that dropped one made every read
        // and every redraw it caused pure waste — the throughput moves nearly every second, and
        // a bar without that module was repainting on every move of a number on no screen.
        let battery = self
            .bar_config
            .shows(ModuleId::Battery)
            .then(battery::read)
            .flatten();
        let hardware_changed = battery != self.battery;
        self.battery = battery;

        // A gated sampler is skipped whole, previous-sample state and all: its delta only has
        // to stay meaningful while something displays it, and the file is read once at startup,
        // so a sampler gated off today is not one that resumes mid-baseline tomorrow.
        let traffic_changed =
            self.bar_config.shows(ModuleId::NetworkThroughput) && self.traffic.sample();
        let heat_changed =
            self.bar_config.shows(ModuleId::Temperature) && self.thermometer.sample();
        let load_changed = (self.bar_config.shows(ModuleId::Processor)
            || self.bar_config.shows(ModuleId::Ram))
            && self.stats.sample();
        self.reconcile_tray();

        if load_changed || hardware_changed || traffic_changed || heat_changed {
            self.bars.mark_all_dirty();
            self.try_render();
        }
        let monotonic = self.now();
        let outcome = self.stats_timer.arm(monotonic, STATS_INTERVAL);
        self.note_timer("bar.stats", outcome);
    }

    pub(super) fn request_backlight_snapshot(&mut self) {
        if self
            .pending_backlight_refresh
            .is_some_and(|demand| matches!(demand.request, BacklightRequest::Target(_)))
        {
            return;
        }
        self.queue_backlight_request(BacklightRequest::Sample);
    }

    fn queue_backlight_request(&mut self, request: BacklightRequest) {
        self.backlight_generation = self.backlight_generation.wrapping_add(1);
        self.pending_backlight_refresh = Some(BacklightSnapshotDemand {
            generation: self.backlight_generation,
            worker_epoch: self.backlight_worker_epoch,
            intent: self.backlight_intent,
            request,
        });
        self.submit_backlight_snapshot();
        self.ensure_backlight_worker(self.now());
    }

    fn submit_backlight_snapshot(&mut self) {
        use crate::platform::backlight_worker::Admission;

        let Some(demand) = self.pending_backlight_refresh else {
            return;
        };
        let Some(worker) = self.backlight_worker.as_ref() else {
            return;
        };
        match worker.submit(demand) {
            // Coalesced counts as answered. The sample was dropped because a brightness change is
            // already queued, and setting the brightness reads it afterwards — holding the sample
            // to offer again is asking a second time for a reading already on its way.
            Admission::Accepted | Admission::Coalesced => self.pending_backlight_refresh = None,
            // The worker held its mailbox for an instant. The demand stays owed and the next cycle
            // offers it again.
            Admission::Busy => {}
            // Kept for the worker that replaces this one: the retry above builds a new one, and
            // whatever this demand was for is still wanted.
            Admission::Closed => {}
        }
    }

    fn ensure_backlight_worker(&mut self, now: Duration) {
        if self.backlight_worker.is_some()
            || self.pending_backlight_refresh.is_none()
            || self.backlight_worker_retry.remaining(now).is_some()
        {
            return;
        }
        let epoch = self.backlight_worker_epoch.wrapping_add(1);
        #[cfg(test)]
        let worker = (self.backlight_worker_start)();
        #[cfg(not(test))]
        let worker = BacklightSnapshotWorker::new();
        match worker {
            Ok(worker) => {
                self.backlight_worker_epoch = epoch;
                if let Some(demand) = self.pending_backlight_refresh.as_mut() {
                    demand.worker_epoch = epoch;
                }
                self.backlight_worker = Some(worker);
                self.submit_backlight_snapshot();
            }
            Err(error) => {
                self.backlight_worker_retry.failed(now);
                let message = format!("snapshot worker unavailable; retrying: {error}");
                self.log.error("bar.backlight", &message);
            }
        }
    }

    pub(super) fn retry_backlight_worker(&mut self, now: Duration) {
        if self.backlight_worker_retry.is_due(now) {
            self.backlight_worker_retry.cancel();
            self.ensure_backlight_worker(now);
        }
    }

    pub(super) fn shutdown_backlight_worker(&mut self) {
        self.backlight_worker_retry.cancel();
        drop(self.backlight_worker.take());
    }

    pub(super) fn drain_backlight_snapshots(&mut self) {
        let result = self
            .backlight_worker
            .as_ref()
            .and_then(BacklightSnapshotWorker::drain);
        if let Some(result) = result {
            self.apply_backlight_snapshot(result);
        }
        self.submit_backlight_snapshot();
    }

    pub(super) fn apply_backlight_snapshot(&mut self, result: BacklightSnapshotResult) {
        if result.demand.generation != self.backlight_generation
            || result.demand.worker_epoch != self.backlight_worker_epoch
            || result.demand.intent != self.backlight_intent
        {
            return;
        }
        self.backlight_worker_retry = ServiceRetry::default();
        self.desired_backlight = None;
        self.backlight_next_sample_at = match result.brightness {
            Some(_) => None,
            None => Some(self.now() + BACKLIGHT_ABSENT_POLL_INTERVAL),
        };
        if result.brightness != self.backlight {
            self.backlight = result.brightness;
            self.bars.mark_all_dirty();
            self.try_render();
        }
    }

    /// Starts the audio subscription and takes a first reading, so the modules are correct before
    /// anything changes rather than only after the first event.
    ///
    /// An absent PulseAudio client leaves both endpoints unavailable and nothing else affected:
    /// the audio modules read as silent, and the rest of the bar never learns there was a problem.
    pub(super) fn connect_audio(&mut self) {
        if self.audio_events.is_some() {
            return;
        }
        self.audio_retry_at = Instant::now() + AUDIO_RETRY_INTERVAL;
        // On the loop's own context, so the signals arrive on the same turn as everything else
        // GLib carries for it. Preparation adds only a one-shot deadline descriptor.
        self.audio_events = AudioEvents::start(&self.glib, &self.audio_helpers);
        self.report_audio_health();
        if self.audio_events.is_some() {
            self.audio_connection_epoch = self.audio_connection_epoch.wrapping_add(1);
            self.request_audio_refresh();
            self.ensure_audio_worker(self.now());
        }
    }

    fn report_audio_health(&mut self) {
        if matches!(self.audio_events, Some(AudioEvents::Preparing(..))) {
            return;
        }
        if let Some(health) = audio_news(
            audio_health(self.audio_events.as_ref()),
            self.audio_reported_health,
        ) {
            self.audio_reported_health = health;
            match health {
                // The bar keeps everything but its volume, and this retries every five seconds
                // without ever having said so.
                AudioHealth::Absent => self.log.state(
                    "bar.audio",
                    "no sound server answering; the bar keeps everything but its volume",
                ),
                // The state that existed and was invisible: a helper process stands in for the
                // session manager, and every reading afterwards comes from the lesser source.
                AudioHealth::Degraded => self.log.state(
                    "bar.audio",
                    "the session manager did not answer; watching a helper process instead",
                ),
                AudioHealth::Full => self.log.state(
                    "bar.audio",
                    "the session manager answered; volume is live again",
                ),
            }
        }
    }

    /// Connects to the session bus, claims the watcher name politely, and registers as a host
    /// with whoever answers for it today.
    ///
    /// The claim never fights: with another watcher alive it waits in the daemon's queue, this
    /// process registers with that watcher as an ordinary host, and the claim matures only when
    /// the other owner exits. Alone, the claim lands and the tray exists because this process
    /// answers for it — in which case registering as a host over the bus would be a call to
    /// ourselves, which is why it only happens when the watcher is somebody else.
    /// Keeps the tray's session bus connected, no more often than backoff allows.
    ///
    /// [`Self::connect_tray`] used to run exactly once and give up in silence, so a shell that
    /// started before the session bus had no tray for the rest of the session and never said
    /// why. A missing bus is now tried again on a backoff; a bus that closed is let go of, with
    /// the watcher claim and the subscriptions that lived on it, and claimed afresh.
    pub(super) fn ensure_tray(&mut self, now: Duration) {
        if self.session_bus.as_ref().is_some_and(SystemBus::is_closed) {
            self.log
                .error("tray.bus", "the session bus closed; reconnecting the tray");
            // The watcher first, while its bus is there to release the name on; then the bus,
            // which takes the item and watcher subscriptions with it.
            self.tray_watcher = None;
            self.session_bus = None;
            self.tray_bus_retry.failed(now);
        }
        if self.session_bus.is_some() || !self.tray_bus_retry.ready(now) {
            return;
        }
        self.tray_bus_retry.cancel();
        self.connect_tray();
        if self.session_bus.is_some() {
            self.tray_bus_retry.healthy();
        } else {
            self.tray_bus_retry.failed(now);
            self.log.error(
                "tray.bus",
                "the session bus is unavailable; the tray will be tried again",
            );
        }
    }

    pub(super) fn connect_tray(&mut self) {
        if self.session_bus.is_some() {
            return;
        }
        let Some(bus) = self.glib.with_thread_default(SystemBus::connect_session) else {
            return;
        };
        if tray::watcher_present(&bus) {
            tray::register_host(&bus, std::process::id());
        }
        // Claimed under this loop's own context: everything GDBus dispatches for the watcher —
        // method calls, property reads, the name callbacks — lands in whichever context was
        // thread-default at registration, and the global default one is iterated by nobody here.
        self.tray_watcher = self.glib.with_thread_default(|| TrayWatcher::claim(&bus));
        // What replaces asking the bus every second. Two subscriptions cover everything the tray
        // can do: the watcher says when an item appears or goes — including one whose process
        // died, which it reports as an unregistration — and the item interface says when one
        // changes its icon, title or status.
        //
        // Subscribed under this loop's own context, exactly as the watcher above is claimed: a
        // GDBus subscription delivers to whichever context was thread-default when it was made,
        // and outside this push that is the global default one, which nothing here iterates.
        let flag: *mut c_void = std::ptr::from_mut::<bool>(&mut self.tray_dirty).cast();
        let mut bus = bus;
        self.glib.with_thread_default(|| {
            bus.watch_interface(tray::WATCHER_INTERFACE, Some(tray::WATCHER_PATH), flag);
            // Any path: an item's object path is chosen by the application that publishes it.
            bus.watch_interface(tray::ITEM_INTERFACE, None, flag);
        });
        self.session_bus = Some(bus);
        self.submit_tray_snapshot();
    }

    /// Re-reads the tray, but only when something on the bus said it moved.
    ///
    /// Called every loop turn and almost always does nothing. Reading one item costs seven D-Bus
    /// round trips — and an eighth carrying its whole bitmap when it publishes pixels rather than
    /// an icon name — each of which wakes the application that owns it. Doing that once a second
    /// meant waking every tray application several times a second to ask about an icon that had
    /// not changed since the last time.
    pub(super) fn refresh_tray(&mut self) {
        let announced = std::mem::replace(&mut *self.tray_dirty, false);
        // The other half, and not a belt on the same braces: when this process is the watcher,
        // an item registering is something it is told directly, and whether the daemon reflects
        // a connection's own broadcast back to it is not a thing to hang a visible path on.
        let watcher = self
            .tray_watcher
            .as_ref()
            .filter(|watcher| watcher.active());
        let moved = match (watcher, self.tray_local_items.as_deref()) {
            (Some(watcher), Some(previous)) => watcher.items_differ(previous),
            // The watcher itself appeared or went, which moves the list by definition.
            (Some(_), None) | (None, Some(_)) => true,
            (None, None) => false,
        };
        if !announced && !moved {
            return;
        }
        // Copied only now that something actually moved, rather than once a turn to find out.
        self.tray_local_items = watcher.map(TrayWatcher::items);
        self.tray_reconcile_ticks = 0;
        self.submit_tray_snapshot();
    }

    /// Reads the tray back from the bus on a slow cadence, whatever the signals have said.
    ///
    /// Not a poll wearing a longer interval: the signals are what keep the tray current, and this
    /// is what keeps it correct. An application that changes its icon without announcing it — and
    /// they exist — would otherwise leave the wrong one on the bar for the rest of the session.
    pub(super) fn reconcile_tray(&mut self) {
        self.tray_reconcile_ticks = self.tray_reconcile_ticks.saturating_add(1);
        if self.tray_reconcile_ticks < TRAY_RECONCILE_TICKS {
            return;
        }
        self.tray_reconcile_ticks = 0;
        self.submit_tray_snapshot();
    }

    /// Requests one off-thread, coalesced snapshot of the current watcher state.
    fn submit_tray_snapshot(&mut self) {
        let Some(worker) = self.tray_worker.as_ref() else {
            return;
        };
        let generation = self.tray_generation.wrapping_add(1);
        let local_entries = self
            .tray_watcher
            .as_ref()
            .filter(|watcher| watcher.active())
            .map(|watcher| watcher.items());
        if worker.submit(TraySnapshotRequest {
            generation,
            local_entries,
        }) {
            self.tray_generation = generation;
            self.tray_refresh_pending = false;
        } else {
            self.tray_refresh_pending = true;
        }
    }

    fn apply_tray_snapshot(&mut self, next: Vec<TrayItem>) -> bool {
        if next == self.tray {
            return false;
        }
        // Handles are assigned on first sight and dropped with the item, so one is never reused
        // for a different application.
        for item in &next {
            let key = item.key();
            if !self.tray_handles.contains_key(&key) {
                self.tray_handles.insert(key, self.next_tray_handle);
                self.next_tray_handle += 1;
            }
        }
        let live: std::collections::HashSet<String> = next.iter().map(TrayItem::key).collect();
        self.tray_handles.retain(|key, _| live.contains(key));
        self.tray = next;
        true
    }

    /// Re-reads the system-bus daemons, but only when one of them said something moved.
    ///
    /// Called every loop turn and almost always does nothing: the flag is what makes this
    /// event-driven rather than a poll wearing a poll's clothes.
    pub(super) fn refresh_system_services(&mut self) {
        if !*self.services_dirty {
            return;
        }
        *self.services_dirty = false;
        self.services_snapshot_retry.cancel();
        self.services_generation = self.services_generation.wrapping_add(1);
        self.pending_services = Some(ServicesDemand {
            generation: self.services_generation,
        });
        self.submit_pending_services();
    }

    pub(super) fn services_connected(&mut self, now: Duration) {
        *self.services_dirty = true;
        self.refresh_system_services();
        self.ensure_services_worker(now, true);
    }

    pub(super) fn retry_services_snapshot(&mut self, now: Duration) {
        if !self.services_snapshot_retry.is_due(now) {
            return;
        }
        // Consume the deadline even if admission is busy. The existing pending slot then
        // owns delivery; an expired retry must not keep the poll awake while a read runs.
        self.services_snapshot_retry.cancel();
        self.pending_services = Some(ServicesDemand {
            generation: self.services_generation,
        });
        self.submit_pending_services();
    }

    pub(super) fn ensure_services_worker(&mut self, now: Duration, bus_available: bool) {
        if !bus_available
            || self.services_worker.is_some()
            || !self.services_worker_retry.ready(now)
        {
            return;
        }
        self.services_worker_retry.cancel();
        match self.create_services_worker() {
            Ok(worker) => {
                self.services_worker = Some(worker);
                self.submit_pending_services();
            }
            Err(error) => {
                self.services_worker_retry.failed(now);
                self.log.error(
                    "system.services",
                    &format!("could not start worker; retrying: {error}"),
                );
            }
        }
    }

    fn create_services_worker(
        &mut self,
    ) -> Result<crate::platform::system_services_worker::SystemServicesWorker, String> {
        #[cfg(test)]
        if let Some(start) = self.services_worker_start.as_mut() {
            return start();
        }
        crate::platform::system_services_worker::SystemServicesWorker::new()
    }

    fn submit_pending_services(&mut self) {
        let Some(worker) = self.services_worker.as_ref() else {
            return;
        };
        while let Some(&(demand, action)) = self.pending_radio.front() {
            if worker.submit_action(demand, action)
                != crate::platform::system_services_worker::Admission::Accepted
            {
                return;
            }
            self.pending_radio.pop_front();
        }
        let Some(demand) = self.pending_services else {
            return;
        };
        if matches!(
            worker.submit(demand),
            crate::platform::system_services_worker::Admission::Accepted
        ) {
            self.pending_services = None;
        }
    }

    pub(super) fn drain_system_services(&mut self) {
        let results = self
            .services_worker
            .as_ref()
            .map(|worker| worker.drain())
            .unwrap_or_default();
        for result in results {
            self.apply_services_snapshot(result);
        }
        self.submit_pending_services();
    }

    fn apply_services_snapshot(&mut self, result: crate::platform::system_services_worker::Result) {
        self.apply_services_snapshot_at(result, self.now());
    }

    fn apply_services_snapshot_at(
        &mut self,
        result: crate::platform::system_services_worker::Result,
        now: Duration,
    ) {
        if result.generation != self.services_generation {
            return;
        }
        match result.services {
            Ok(next) => {
                self.services_snapshot_retry.healthy();
                self.services_worker_retry.healthy();
                if next != self.services {
                    self.services = next;
                    self.bars.mark_all_dirty();
                    self.try_render();
                }
            }
            Err(_) => self.services_snapshot_retry.failed(now),
        }
    }

    /// Reads whatever the subscription has to say and refreshes once if any of it mattered.
    ///
    /// A burst of twenty events costs one query, and a stream that ended drops the subscription
    /// so the next loop turn restarts it — a PulseAudio restart must not require restarting
    /// Rhyven, the same way a compositor restart does not.
    pub(super) fn drain_audio_events(&mut self) {
        let Some(events) = self.audio_events.as_mut() else {
            return;
        };
        match events.drain(&self.audio_helpers) {
            Some(true) => self.request_audio_refresh(),
            Some(false) => {}
            None => {
                self.lose_audio_connection();
            }
        }
        self.report_audio_health();
    }

    fn lose_audio_connection(&mut self) {
        self.audio_events = None;
        self.audio_retry_at = Instant::now() + AUDIO_RETRY_INTERVAL;
        self.audio_connection_epoch = self.audio_connection_epoch.wrapping_add(1);
        self.audio_generation = self.audio_generation.wrapping_add(1);
        self.pending_audio_refresh = None;
        self.audio_write_outstanding = false;
        self.audio_refresh_deferred = false;
        if let Some(worker) = self.audio_worker.as_ref() {
            worker.set_connection_epoch(self.audio_connection_epoch);
        }
        self.audio_worker_retry.cancel();
        self.adopt_audio(AudioState::default());
    }

    pub(super) fn request_audio_refresh(&mut self) {
        // Not while an act of our own is still out. The sound server announces every change it
        // makes, including the ones this shell asked for, so a burst of ten notches produces ten
        // announcements — and a reading taken on the first of them describes a server that has
        // applied one write and knows nothing of the nine behind it.
        //
        // Such a reading passes both guards: it is the newest generation, and it carries the
        // current intent, because a sample performs no act and inherits whatever number is
        // standing. So it looks fresh and is not, and adopting it puts the level back to where
        // the first notch left it — which is a wheel that climbs one step however far it is
        // turned. Measured before this: ten notches moved the volume by one.
        //
        // Retain one invalidation rather than querying mid-write: an external change may arrive
        // after the worker's final query but before its result is consumed. Its own post-write
        // reading cannot cover that window, so after the latest act settles we read once more.
        if self.audio_write_outstanding {
            self.audio_refresh_deferred = true;
            return;
        }
        self.queue_audio_request(AudioRequest::Sample);
    }

    /// Hands one act to the worker, and takes the reading that follows it as the same errand.
    ///
    /// The act goes there rather than happening here because it is slow: setting a level through
    /// the sound server is five and a half milliseconds, measured on this machine, and a wheel
    /// hands over ten notches faster than a person can think. Done on this thread that is
    /// fifty-five milliseconds in which the bar cannot redraw — which is what a level that lags
    /// the wheel turning it actually is.
    ///
    /// The intent rises with every act, so a reading of the machine as it was before this one can
    /// be told apart from a reading of it after, and only the second is worth drawing.
    pub(super) fn queue_audio_request(&mut self, request: AudioRequest) {
        self.audio_generation = self.audio_generation.wrapping_add(1);
        if !matches!(request, AudioRequest::Sample) {
            self.audio_intent = self.audio_intent.wrapping_add(1);
            self.audio_write_outstanding = true;
        }
        self.pending_audio_refresh = Some(
            AudioSnapshotDemand {
                generation: self.audio_generation,
                connection_epoch: self.audio_connection_epoch,
                intent: self.audio_intent,
                request,
            }
            .after_pending(self.pending_audio_refresh),
        );
        self.submit_audio_refresh();
    }

    fn submit_audio_refresh(&mut self) {
        let Some(demand) = self.pending_audio_refresh else {
            return;
        };
        if let Some(worker) = self.audio_worker.as_ref() {
            worker.set_connection_epoch(self.audio_connection_epoch);
        }
        if self
            .audio_worker
            .as_ref()
            .is_some_and(|worker| worker.submit(demand))
        {
            self.pending_audio_refresh = None;
        }
    }

    fn retry_audio_worker(&mut self, now: Duration) {
        if self.audio_worker_retry.is_due(now) {
            self.audio_worker_retry.cancel();
            self.ensure_audio_worker(now);
        }
    }

    fn ensure_audio_worker(&mut self, now: Duration) {
        if self.audio_worker.is_some() || self.pending_audio_refresh.is_none() {
            return;
        }
        let worker = self.create_audio_worker();
        match worker {
            Ok(worker) => {
                self.audio_worker = Some(worker);
                self.audio_worker_retry.cancel();
                self.submit_audio_refresh();
            }
            Err(error) => {
                self.audio_worker_retry.failed(now);
                self.log.error(
                    "bar.audio",
                    &format!("snapshot worker unavailable; retrying: {error}"),
                );
            }
        }
    }

    fn create_audio_worker(&mut self) -> Result<AudioSnapshotWorker, String> {
        #[cfg(test)]
        if let Some(start) = self.audio_worker_start.as_mut() {
            return start();
        }
        AudioSnapshotWorker::new()
    }

    pub(super) fn drain_audio_snapshots(&mut self) {
        let result = self
            .audio_worker
            .as_ref()
            .and_then(AudioSnapshotWorker::drain);
        if let Some(result) = result {
            self.apply_audio_snapshot(result);
        }
        self.submit_audio_refresh();
    }

    pub(super) fn apply_audio_snapshot(&mut self, result: AudioSnapshotResult) {
        // The intent as well as the generation. A reading is only worth drawing if it was taken
        // after the last act the user asked for: one taken before it describes a machine they
        // have already moved on from, and adopting it puts the level back where it was a moment
        // ago — a bar that argues with the wheel turning it.
        if result.demand.generation == self.audio_generation
            && result.demand.connection_epoch == self.audio_connection_epoch
            && result.demand.intent == self.audio_intent
        {
            self.audio_worker_retry.healthy();
            // The act this reading followed is the newest one asked for, so nothing of ours is
            // still in flight and an announcement from the server is worth listening to again.
            self.audio_write_outstanding = false;
            self.pending_audio_refresh = None;
            self.adopt_audio(result.state);
            if std::mem::take(&mut self.audio_refresh_deferred) {
                self.request_audio_refresh();
            }
        }
    }

    /// Folds a reading in, redrawing only when what the modules actually draw has changed.
    fn adopt_audio(&mut self, next: AudioState) {
        if next == self.audio {
            return;
        }
        self.audio = next;
        self.bars.mark_all_dirty();
        self.try_render();
    }

    /// Publishes finished bitmaps into the cache. Results for a cleared generation are stale by
    /// definition and only mark their request complete.
    pub(super) fn drain_tray(&mut self) {
        let results = self.tray_worker.as_ref().map(TrayWorker::drain);
        let Some(results) = results else {
            return;
        };
        for result in results {
            if !self.tray_refresh_pending
                && result.generation == self.tray_generation
                && let Ok(items) = result.items
                && self.apply_tray_snapshot(items)
            {
                self.bars.mark_all_dirty();
                self.try_render();
            }
        }
        if self.tray_refresh_pending {
            self.submit_tray_snapshot();
        }
    }

    /// Resolves a press on one bar. Workspace activation lands with the compositor socket; for
    /// now the indicator is the control that matters, since reaching the center is why the bar
    /// exists at all.
    /// A secondary press on the bar, which only the tray answers.
    ///
    /// Separate from the primary path rather than threading a button through it: every other
    /// module has one behaviour, and giving them all a second one to ignore would be adding a
    /// parameter that is meaningful in exactly one arm.
    /// Resolves a right press on a bar module.
    ///
    /// The right button is the "act here" gesture, complementing the left button's "open the
    /// place this is adjusted": it silences an endpoint, flips a radio, or quiets the bell,
    /// without ever raising a panel — exactly the split the reference bar draws.
    pub(super) fn press_bar_secondary(&mut self, surface: *mut wl_surface, x: f32, y: f32) {
        let Some((id, bounds)) = self.bar_module_geometry_at(surface, x, y) else {
            return;
        };
        match id {
            // Gated on the item actually publishing a menu: opening an empty panel for one
            // that has none says less than doing what the item itself would do.
            ModuleId::Tray(handle) => {
                let has_menu = self
                    .tray
                    .iter()
                    .find(|item| self.tray_handles.get(&item.key()) == Some(&handle))
                    .map(|item| item.has_menu);
                match has_menu {
                    Some(true) => self.open_tray_menu(handle, bounds),
                    Some(false) => self.activate_tray_item(handle),
                    None => {}
                }
            }
            ModuleId::Sound => self.toggle_endpoint_mute(audio::Direction::Output),
            ModuleId::Microphone => self.toggle_endpoint_mute(audio::Direction::Input),
            ModuleId::Bluetooth => self.toggle_bluetooth_radio(),
            ModuleId::Wifi => self.toggle_wireless_radio(),
            ModuleId::Notifications if self.dbus.is_some() => self.toggle_dnd(),
            _ => {}
        }
    }

    fn toggle_endpoint_mute(&mut self, direction: audio::Direction) {
        let endpoint = match direction {
            audio::Direction::Output => &mut self.audio.sink,
            audio::Direction::Input => &mut self.audio.source,
        };
        if !endpoint.available {
            return;
        }
        // Drawn as flipped straight away and confirmed afterwards. The alternative is a mute
        // control that does nothing for as long as the sound server takes to answer, which on a
        // control pressed to stop a noise is the wrong way round.
        endpoint.muted = !endpoint.muted;
        let muted = endpoint.muted;
        self.bars.mark_all_dirty();
        self.try_render();
        self.queue_audio_request(AudioRequest::mute(direction, muted));
    }

    fn toggle_bluetooth_radio(&mut self) {
        if self.services.bluetooth.is_some() && self.system_bus.is_some() {
            self.queue_radio_action(RadioAction::Bluetooth);
        }
    }

    fn toggle_wireless_radio(&mut self) {
        if self.services.wireless_enabled.is_some() && self.system_bus.is_some() {
            self.queue_radio_action(RadioAction::Wireless);
        }
    }

    fn queue_radio_action(&mut self, action: RadioAction) {
        // Eight waiting user actions, plus the worker's single queued and executing requests.
        // Reject overload explicitly; never replace a toggle or make input wait for capacity.
        if self.pending_radio.len() == 8 {
            self.log.error(
                "system.radio",
                "radio action queue full; click not admitted",
            );
            return;
        }
        self.services_generation = self.services_generation.wrapping_add(1);
        let demand = ServicesDemand {
            generation: self.services_generation,
        };
        self.pending_radio.push_back((demand, action));
        self.pending_services = Some(demand);
        self.ensure_services_worker(self.now(), self.system_bus.is_some());
        self.submit_pending_services();
    }

    /// Flips Do Not Disturb from the bar, mirroring what the center's own control does.
    fn toggle_dnd(&mut self) {
        let enabled = !self.state.dnd_enabled();
        self.state.set_dnd_enabled(enabled, self.now());
        // DND changes toast admission, so every toast column is stale too — and the bell's own
        // tint is what just changed.
        self.toasts.mark_all_dirty();
        self.bars.mark_all_dirty();
        self.try_render();
    }

    /// Adjusts whatever the module under the pointer controls, by one step per notch.
    pub(super) fn scroll_bar_module(&mut self, surface: *mut wl_surface, notches: i32) {
        if notches == 0 {
            return;
        }
        let (x, y) = self.pointer_position;
        if crate::runtime::scroll::narrating() {
            let module = self.bar_module_at(surface, x, y);
            crate::platform::log::line(
                crate::platform::log::Level::Debug,
                "scroll",
                &format!("{notches} notch(es) at {x},{y} over {module:?}"),
            );
        }
        let direction = match self.bar_module_at(surface, x, y) {
            Some(ModuleId::Sound) => audio::Direction::Output,
            Some(ModuleId::Microphone) => audio::Direction::Input,
            Some(ModuleId::Backlight) => return self.scroll_backlight(notches),
            _ => return,
        };
        let endpoint = match direction {
            audio::Direction::Output => &mut self.audio.sink,
            audio::Direction::Input => &mut self.audio.source,
        };
        if !endpoint.available {
            return;
        }
        // Turning the wheel means "I want to hear the difference": a muted endpoint unmutes
        // first, the way the reference's audio service clears mute on any volume change.
        // Without this, scrolling a muted sink silently adjusts a level nobody hears.
        // Stepped from what the bar is drawing, and drawn immediately. The level the wheel is
        // moving has to follow the wheel, not the sound server: every notch already steps from
        // the one before it rather than from the last reading, which is what makes ten fast
        // notches ten steps instead of ten attempts at the same one.
        let before = *endpoint;
        let target = stepped_volume(endpoint.volume, notches);
        if target == endpoint.volume && !endpoint.muted {
            return;
        }
        endpoint.volume = target;
        // Turning the wheel means "I want to hear the difference", so a muted endpoint comes back.
        endpoint.muted = false;
        if *endpoint != before {
            self.bars.mark_all_dirty();
            self.try_render();
        }
        self.queue_audio_request(AudioRequest::volume(direction, target));
    }

    /// Moves the screen's brightness by one step a notch.
    ///
    /// Read back rather than assumed: the tool may be absent or may refuse, and a bar that showed
    /// the level it asked for would be telling the user something untrue about their own screen.
    pub(super) fn scroll_backlight(&mut self, notches: i32) {
        let Some(current) = self
            .desired_backlight
            .or_else(|| self.backlight.map(|brightness| brightness.percentage))
        else {
            return;
        };
        let target = backlight::stepped(current, notches, BRIGHTNESS_STEP);
        if target == current {
            return;
        }
        self.backlight_intent = self.backlight_intent.wrapping_add(1);
        self.desired_backlight = Some(target);
        self.backlight_next_sample_at = None;
        self.queue_backlight_request(BacklightRequest::Target(target));
    }

    /// Opens a tray item's own menu, which for a good number of applications is the only way in.
    ///
    /// Spawned as its own process, the way every other overlay in this shell is: the bar lives in
    /// the resident process and a menu needs a surface, a pointer grab and a life of its own.
    fn open_tray_menu(&mut self, handle: usize, icon: Rect) {
        let Some(item) = self
            .tray
            .iter()
            .find(|item| self.tray_handles.get(&item.key()) == Some(&handle))
        else {
            return;
        };
        // This executable itself rather than a name, exactly as the control center and the lock
        // are: a shell started from a build directory has to open its own menu, not whichever
        // older copy happens to be installed on `PATH`. Through `/proc/self/exe` rather than
        // `current_exe()`, which reads the same link as a path and answers `(deleted)` once an
        // upgrade has replaced the file — see `LockChild::spawn` for the whole of it.
        let executable = "/proc/self/exe";
        // The bus name and the object path are passed as separate arguments to a process, never
        // interpolated into a shell: both are chosen by whichever application published the item.
        // Where the icon sits and where the bar ends, so the menu opens under the thing that was
        // pressed rather than in the middle of the screen. The overlay is its own process, so the
        // only way across is its arguments — and it is only a hint: a menu that would fall off an
        // edge moves back on.
        let argv = self.tray_menu_argv(executable, &item.service.clone(), &item.path.clone(), icon);
        self.launch(&argv, "bar.traymenu");
    }

    /// Which module sits under a point on one bar, if any.
    fn bar_module_at(&mut self, surface: *mut wl_surface, x: f32, y: f32) -> Option<ModuleId> {
        self.bar_module_geometry_at(surface, x, y).map(|(id, _)| id)
    }

    /// The module under a point together with where it is drawn on screen.
    ///
    /// The bounds are what lets a menu opened by a module appear under that module rather than in
    /// the middle of the display.
    fn bar_module_geometry_at(
        &mut self,
        surface: *mut wl_surface,
        x: f32,
        y: f32,
    ) -> Option<(ModuleId, Rect)> {
        let bar = self
            .bars
            .find_surface(surface)
            .and_then(|index| self.bars.bars().get(index))?;
        let workspaces = self
            .bars
            .workspaces_for(&self.output_name(bar.output_global), self.now());
        let arranged = self.bar_modules(workspaces);
        let layout = self.bar_layout(bar.surface.width as f32);
        layout.module_geometry_at(x, y, arranged.modules())
    }

    pub(super) fn press_bar(&mut self, surface: *mut wl_surface, x: f32, y: f32) {
        // Resolved here rather than on enter, so a bar that appeared or disappeared in between
        // cannot redirect the press.
        let Some(bar) = self
            .bars
            .find_surface(surface)
            .and_then(|index| self.bars.bars().get(index))
        else {
            return;
        };
        let origin = bar.output_global;
        let workspaces = self
            .bars
            .workspaces_for(&self.output_name(bar.output_global), self.now());
        let arranged = self.bar_modules(workspaces);
        let layout = self.bar_layout(bar.surface.width as f32);
        match layout.hit(x, y, arranged.modules()) {
            Some(BarIntent::ActivateModule(id)) => {
                // Where the pressed module sits, so a panel it opens can hang under it.
                let anchor_x = self
                    .bar_module_geometry_at(surface, x, y)
                    .map(|(_, bounds)| (bounds.x + bounds.width * 0.5).round() as i32);
                self.press_bar_module(id, anchor_x, origin)
            }
            Some(BarIntent::ActivateWorkspace(id)) => self.activate_workspace(id),
            None => {}
        }
    }

    /// What pressing each right-side module does. The layout reports only which module was
    /// pressed; every behavior a module has lives here, so adding one never touches geometry.
    pub(super) fn press_bar_module(&mut self, id: ModuleId, anchor_x: Option<i32>, origin: u32) {
        match id {
            // The panel opens on the screen this bar is on, not on whichever one the compositor
            // reports as focused — those are the same monitor only by coincidence.
            ModuleId::Notifications if self.dbus.is_some() => {
                self.toggle_center(Some(origin), anchor_x)
            }
            ModuleId::Notifications => {}
            // A tray press is sent back to the application that published the item. The
            // position is resolved against the list the frame was drawn from, so an item that
            // vanished between the draw and the press activates nothing rather than its
            // neighbour.
            ModuleId::Tray(handle) => self.activate_tray_item(handle),
            // The profile module acts in place: a press steps to the next profile, the way the
            // reference's does. It is a three-state switch, and a switch opens nothing.
            ModuleId::PowerProfile => self.cycle_power_profile(),
            // The whole panel, which is what this module has always meant: it names no one
            // control, so it opens all of them.
            ModuleId::ControlCenter => self.open_control_center(anchor_x, None),
            ModuleId::Date => {
                let argv = vec![
                    "/proc/self/exe".to_owned(),
                    "calendar".to_owned(),
                    anchor_x.unwrap_or(0).to_string(),
                    self.bar_reserved_height().to_string(),
                ];
                self.launch(&argv, "bar.calendar");
            }
            // Everything the control center can actually change opens it on its own card. A
            // module that shows a level the user can adjust and then does nothing when pressed is
            // the shell knowing where to send them and refusing to; one that opened the whole
            // panel made them find, among a dozen cards, the one they had just pressed.
            ModuleId::Wifi => self.open_control_center(anchor_x, Some(Quick::Wifi)),
            ModuleId::Bluetooth => self.open_control_center(anchor_x, Some(Quick::Bluetooth)),
            ModuleId::Sound => self.open_control_center(anchor_x, Some(Quick::Sound)),
            ModuleId::Microphone => self.open_control_center(anchor_x, Some(Quick::Microphone)),
            // The backlight opens on its own level. It used to open nothing, on the reasoning
            // that the wheel was all its module promised and a whole panel would out-promise it —
            // which was true of the whole panel and is not true of one card.
            ModuleId::Backlight => self.open_control_center(anchor_x, Some(Quick::Brightness)),
            // Readings with nothing behind them. Throughput and load are facts rather
            // than settings, and a panel opened from one would have nothing in it about the thing
            // that was pressed.
            ModuleId::Processor
            | ModuleId::Ram
            | ModuleId::Temperature
            | ModuleId::NetworkThroughput
            | ModuleId::Battery
            | ModuleId::Clock
            | ModuleId::WindowTitle
            // A press on the pills is an `ActivateWorkspace`, resolved before this: what reaches
            // here is the strip of plate around them, which activates nothing.
            | ModuleId::Workspaces => {}
        }
    }

    /// Steps the power profile to the next one, wrapping past the last.
    fn cycle_power_profile(&mut self) {
        let Some(current) = self.services.power_profile else {
            return;
        };
        let next = current.next();
        let accepted = self
            .system_bus
            .as_ref()
            .is_some_and(|bus| system_services::set_power_profile(bus, next));
        if accepted {
            self.refresh_services_now();
        }
    }

    /// Schedules a post-write read without doing D-Bus work on the event loop.
    fn refresh_services_now(&mut self) {
        *self.services_dirty = true;
        self.bars.mark_all_dirty();
        self.try_render();
    }

    /// Opens the quick-controls panel.
    ///
    /// Spawned rather than drawn here. The panel is an overlay with its own short-lived process,
    /// the same as the launcher and the screenshot tool, and its own control socket already makes
    /// a second copy refuse to start — so pressing twice cannot open two.
    ///
    /// The binary is this process's own rather than a name on `PATH`: a shell started from a
    /// build directory has to open its own panel, not whichever older copy happens to be
    /// installed. Reached through `/proc/self/exe`, which keeps working after an upgrade has
    /// replaced the file on disk — see `LockChild::spawn` for why `current_exe()` does not.
    fn open_control_center(&mut self, anchor_x: Option<i32>, quick: Option<Quick>) {
        let executable = "/proc/self/exe";
        // Where the pressed module sits goes along, the same way the tray menu's anchor does:
        // the overlay is its own process, and its arguments are the only way across. The card
        // travels the same way, and it is also what the running panel is known by, so pressing
        // one module twice closes it and a different one replaces it in one press.
        let argv = self.control_center_argv(executable, anchor_x, quick);
        self.launch(&argv, "bar.controlcenter");
    }

    /// Launches one of the overlays a press opens, and says so when it cannot.
    ///
    /// A press that opens nothing is the whole failure a person sees. Swallowed, it left them
    /// with a button that did nothing and nothing anywhere to say why.
    /// What this bar tells an overlay it opens.
    ///
    /// Owners for the same reason the layout and the colours are: the call that spawns a process
    /// cannot be reached by a test, and the numbers these carry are this bar's own. A panel told
    /// a height somebody wrote down instead of the one this bar actually reserves opens inside
    /// it, and nothing reports that.
    pub(super) fn control_center_argv(
        &self,
        executable: &str,
        anchor_x: Option<i32>,
        quick: Option<Quick>,
    ) -> Vec<String> {
        control_center_argv(executable, anchor_x, self.bar_reserved_height(), quick)
    }

    pub(super) fn tray_menu_argv(
        &self,
        executable: &str,
        service: &str,
        path: &str,
        icon: Rect,
    ) -> Vec<String> {
        vec![
            executable.to_owned(),
            "traymenu".to_owned(),
            service.to_owned(),
            path.to_owned(),
            format!("{}", (icon.x + icon.width * 0.5).round() as i32),
            // Where the bar ends, not where the icon does. They differ by whatever the bar keeps
            // below its row, and a menu opened at the icon's own edge sits inside the bar the
            // moment a file gives it any room down there.
            format!("{}", self.bar_reserved_height()),
        ]
    }

    fn launch(&mut self, argv: &[String], key: &'static str) {
        match process::command_for(argv, false, None) {
            Ok(command) => {
                if let Err(error) = process::spawn(command) {
                    self.log.error(key, &format!("nothing opened: {error}"));
                }
            }
            Err(error) => self.log.error(key, &format!("nothing opened: {error}")),
        }
    }

    /// Asks a tray item to do whatever it considers its primary action.
    fn activate_tray_item(&mut self, handle: usize) {
        let Some(index) = self
            .tray
            .iter()
            .position(|item| self.tray_handles.get(&item.key()) == Some(&handle))
        else {
            return;
        };
        // An item that declared its menu IS its interaction gets the menu on a left press too:
        // activating it would do nothing, and a dead click reads as a broken tray.
        if self.tray[index].only_menu
            && self.tray[index].has_menu
            && let Some(bounds) = self.tray_module_bounds(handle)
        {
            return self.open_tray_menu(handle, bounds);
        }
        // The pointer's last known position, which the specification has applications use to
        // place their own menus. Zeroes would open a window in the corner of the display.
        let (x, y) = self.pointer_position;
        let Some(bus) = self.session_bus.as_ref() else {
            return;
        };
        tray::activate(bus, &self.tray[index], x as i32, y as i32);
    }

    /// Where the tray item under the pointer is drawn, resolved from the bar that holds it.
    fn tray_module_bounds(&mut self, handle: usize) -> Option<Rect> {
        let PointerFocus::Bar(surface) = self.pointer_focus else {
            return None;
        };
        let (x, y) = self.pointer_position;
        match self.bar_module_geometry_at(surface, x, y) {
            Some((ModuleId::Tray(under), bounds)) if under == handle => Some(bounds),
            _ => None,
        }
    }

    /// A middle press on the bar: the tray's own second gesture, and nothing else's.
    pub(super) fn press_bar_tertiary(&mut self, surface: *mut wl_surface, x: f32, y: f32) {
        let Some((ModuleId::Tray(handle), _)) = self.bar_module_geometry_at(surface, x, y) else {
            return;
        };
        let Some(bus) = self.session_bus.as_ref() else {
            return;
        };
        let Some(item) = self
            .tray
            .iter()
            .find(|item| self.tray_handles.get(&item.key()) == Some(&handle))
        else {
            return;
        };
        let (x, y) = self.pointer_position;
        tray::secondary_activate(bus, item, x as i32, y as i32);
    }

    /// Switching workspaces is the only thing the bar ever asks the compositor to do. It never
    /// manipulates windows.
    ///
    /// The dispatcher is a Lua call, `hl.dsp.focus({ workspace = N })`, not the plain-text
    /// `workspace N` form Hyprland's stock dispatch grammar accepts — this build routes every
    /// dispatch through a Lua config layer that rejects the plain form outright.
    fn activate_workspace(&mut self, id: i32) {
        let Some(paths) = self.hypr_sockets.clone() else {
            return;
        };
        let dispatch = DispatchDemand {
            id,
            connection_epoch: self.hypr_connection_epoch,
            paths,
        };
        self.submit_hypr_dispatch(dispatch);
    }

    fn submit_hypr_dispatch(&mut self, dispatch: DispatchDemand) {
        let Some(worker) = self.hypr_worker.as_ref() else {
            self.pending_hypr_dispatch = Some(dispatch);
            return;
        };
        if !worker.submit_dispatch(dispatch.clone()) {
            self.pending_hypr_dispatch = Some(dispatch);
        }
    }

    fn output_name(&self, output_global: u32) -> String {
        output_name_in(&self.outputs, output_global).to_owned()
    }

    /// The bar carries no text-shaping cost, so unlike the toast and center it hit-tests fresh
    /// on every call rather than needing a cache.
    pub(super) fn resolve_bar_hover(&mut self, surface: *mut wl_surface, x: f32, y: f32) {
        let Some(bar) = self
            .bars
            .find_surface(surface)
            .and_then(|index| self.bars.bars().get(index))
        else {
            return;
        };
        let output_global = bar.output_global;
        let workspaces = self
            .bars
            .workspaces_for(&self.output_name(output_global), self.now());
        let arranged = self.bar_modules(workspaces);
        let layout = self.bar_layout(bar.surface.width as f32);
        let hover = layout
            .hover(x, y, arranged.modules())
            // Filtered at the source, so neither the plate nor the pointer cursor can ever
            // claim a reading is pressable. Presses on one already resolve to nothing.
            .filter(|zone| match zone {
                BarZone::Module(id) => id.is_control(),
                BarZone::WorkspacePill(_) => true,
            });
        let previous = self.bars.hovered_output();
        if !self.bars.set_hover(hover.map(|zone| (output_global, zone))) {
            return;
        }
        self.apply_cursor_shape(cursor_shape_for_hover(hover.is_some()));
        self.bars
            .mark_hover_change_dirty(previous, self.bars.hovered_output());
        self.try_render();
    }

    /// Gives every live output a bar and takes the bar from every output that left.
    pub(super) fn resolve_bars(&mut self) {
        if self.presentation_disabled || self.display.is_null() || self.layer_shell.is_null() {
            return;
        }
        let live: Vec<_> = self
            .outputs
            .iter()
            .map(|output| (output.global, output.scale.max(1)))
            .collect();
        for bar in self
            .bars
            .bars()
            .iter()
            .map(|bar| bar.output_global)
            .filter(|global| !live.iter().any(|(live, _)| live == global))
            .collect::<Vec<_>>()
        {
            self.destroy_bar(bar);
        }
        for (global, scale) in live {
            if !self.bars.has_output(global) {
                // Not straight away after a failure. A bar that lost its renderer is worth
                // another try — GPU resets pass — but on a backoff, not on the next turn: each
                // attempt is a surface, a layer surface and an EGL context created and torn
                // down, and the compositor answers every one with a configure that starts the
                // next.
                if !self
                    .bar_retries
                    .get(&global)
                    .is_none_or(|retry| retry.ready(self.now()))
                {
                    continue;
                }
                self.create_bar(global, scale);
                continue;
            }
            let Some((surface, buffer_scale)) = self.bars.update_output_scale(global, scale) else {
                continue;
            };
            #[cfg(test)]
            if self.uses_synthetic_proxies() {
                self.bar_buffer_scale_requests.push((surface, buffer_scale));
                continue;
            }
            // SAFETY: an already-live bar surface uses compositor v3.
            unsafe {
                surface_set_buffer_scale(surface, buffer_scale);
            }
        }
    }

    fn create_bar(&mut self, output_global: u32, scale: i32) {
        let output = self.output_proxy(output_global);
        let mut surface = LayerSurface {
            scale: SurfaceScale::Integer(scale),
            ..LayerSurface::default()
        };
        #[cfg(test)]
        if self.uses_synthetic_proxies() {
            surface.surface = output.cast();
            surface.layer = output.cast();
            self.bars.push(Bar {
                output_global,
                surface,
            });
            return;
        }
        // SAFETY: compositor, layer shell and output are live proxies owned by this runtime.
        unsafe {
            surface.surface = compositor_create_surface(self.compositor);
            if surface.surface.is_null() {
                return;
            }
            surface.layer = layer_shell_get_surface(
                self.layer_shell,
                surface.surface,
                output,
                LAYER_BOTTOM,
                self.layer_shell_version,
            );
            let data = (self as *mut Self).cast();
            let listener = &self.layer_listener;
            if surface.layer.is_null()
                || add_listener(surface.layer.cast(), listener, data).is_err()
            {
                let synthetic = self.uses_synthetic_proxies();
                surface.destroy(synthetic);
                return;
            }
            let size = self.bar_surface_size();
            layer_set_size(surface.layer, size.0, size.1);
            layer_set_anchor(surface.layer, BAR_ANCHOR);
            layer_set_margin(surface.layer, 0, 0, 0, 0);
            // Reserving the bar's height is what keeps maximized windows out from under it.
            layer_set_exclusive_zone(surface.layer, self.bar_reserved_height());
            layer_set_keyboard_interactivity(surface.layer, 0);
            surface_set_buffer_scale(surface.surface, surface.scale.buffer_scale());
            surface_commit(surface.surface);
        }
        self.bars.push(Bar {
            output_global,
            surface,
        });
    }

    pub(super) fn destroy_bar(&mut self, output_global: u32) {
        let synthetic = self.uses_synthetic_proxies();
        if let Some(mut surface) = self.bars.take_output(output_global) {
            // SAFETY: the bar owns every proxy it destroys here.
            unsafe { surface.destroy(synthetic) };
        }
    }

    /// Takes a bar down because it could not draw, and books the output for a later try.
    ///
    /// Split from [`Self::destroy_bar`] so the two reasons a bar goes stay apart: an output that
    /// left owes nothing, while one whose renderer failed is retried on a backoff rather than on
    /// the next turn. A failure while a wait is already armed leaves the wait alone — the retry
    /// type does that itself — so a burst of failures cannot reset it to zero.
    pub(super) fn retire_bar_after_failure(&mut self, output_global: u32) {
        let now = self.now();
        self.bar_retries
            .entry(output_global)
            .or_default()
            .failed(now);
        self.destroy_bar(output_global);
    }

    pub(super) fn destroy_bars(&mut self) {
        let synthetic = self.uses_synthetic_proxies();
        for mut surface in self.bars.take_all() {
            // SAFETY: the bar owns every proxy it destroys here.
            unsafe { surface.destroy(synthetic) };
        }
    }

    /// Both module clusters, newest state each time they are asked for.
    ///
    /// Built in one place and shared by the render, press, and hover paths, so the three can
    /// never disagree about which modules exist or where they sit. Each `Vec` is in its cluster's
    /// own left-to-right reading order.
    ///
    /// The split follows what a module is, not where it fits: the left cluster reports on this
    /// machine's own load, and the right cluster reports on everything the machine talks to —
    /// devices, links, and the notifications they produce.
    ///
    /// The workspaces come in rather than being read here, because they are the one thing on the
    /// bar that differs between outputs: every other module reports on the machine, which is the
    /// same machine on every screen.
    pub(super) fn bar_modules(
        &self,
        workspaces: Vec<crate::features::bar::model::Workspace>,
    ) -> crate::features::bar::config::Arranged {
        #[cfg(test)]
        self.bar_render_probe
            .preparations
            .set(self.bar_render_probe.preparations.get() + 1);
        let mut pool = vec![
            bar_modules::processor(self.stats.cpu()),
            bar_modules::ram(self.stats.memory()),
        ];
        // A machine whose sysfs names no CPU sensor contributes no thermometer, exactly as a
        // desktop contributes no battery: absence, not a dash.
        pool.extend(self.thermometer.celsius().map(bar_modules::temperature));
        // Tray items sit with the load readings rather than with the devices: they belong to
        // applications running on this machine, which is what the left cluster is about.
        pool.extend(self.tray.iter().filter_map(|item| {
            let handle = *self.tray_handles.get(&item.key())?;
            Some(bar_modules::tray(handle, item))
        }));
        // Hardware that does not exist contributes no module at all. A desktop has no backlight
        // and no battery, and drawing an empty one for a machine on mains would be misleading
        // rather than merely uninformative.
        // Throughput only appears while something is actually routed: a machine with no default
        // route has no link to report on, and `0B 0B` would suggest an idle one that works.
        if self.traffic.interface().is_some() {
            pool.push(bar_modules::network_throughput(self.traffic.throughput()));
        }
        pool.extend(bar_modules::wifi(
            self.services.wireless.as_ref(),
            self.services.wireless_enabled,
        ));
        pool.extend(
            self.services
                .bluetooth
                .map(|state| bar_modules::bluetooth(state, self.services.bluetooth_connected)),
        );
        pool.push(bar_modules::sound(self.audio.sink));
        pool.extend(self.backlight.map(bar_modules::backlight));
        pool.extend(self.battery.map(bar_modules::battery));
        // The focused window's name, for a lane that asks for it. Nothing while focus rests on
        // no window: absence, not an empty plate.
        pool.extend(
            self.window_title
                .as_deref()
                .and_then(bar_modules::window_title),
        );
        pool.push(bar_modules::microphone(self.audio.source));
        let indicator = self.dbus.is_some().then(|| {
            IndicatorState::resolve(self.state.dnd_enabled(), !self.state.history().is_empty())
        });
        pool.extend(bar_modules::right_edge(self.bars.date(), indicator));
        // The door into the control center, and the stance the whole machine has taken. Neither
        // is a reading, which is why they used to sit apart beside the clock — but a lane can name
        // them now, so they join the pool like everything else and the file decides where.
        pool.push(bar_modules::control_center());
        pool.push(bar_modules::clock(self.bars.clock()));
        pool.push(ModuleContent::workspaces(workspaces));

        pool.extend(self.services.power_profile.map(bar_modules::power_profile));
        // What this machine can show, sorted into what somebody asked to see. Both are needed: a
        // lane naming a battery a desktop does not have draws nothing, and hardware no lane names
        // is not drawn either.
        let mut arranged = self.bar_config.arrange(pool);
        // Stamped as the lists leave, so the render, press, and hover paths all budget the same
        // widths for the same strings. A string the cache has not met yet keeps `None` and the
        // layout's own budget until a paint measures it.
        for module in arranged
            .left
            .iter_mut()
            .chain(arranged.center.iter_mut())
            .chain(arranged.right.iter_mut())
        {
            for reading in &mut module.readings {
                reading.width = self
                    .bar_value_widths
                    .get(&(reading.text.clone(), reading.weight))
                    .copied();
            }
        }
        arranged
    }

    /// Arranged once per bar rather than once per frame, because the workspaces a bar shows are
    /// its own output's. Everything else is the same on every screen, and the measuring cache is
    /// shared, so the second bar's arrangement costs the walk and no shaping.
    pub(super) fn render_bars(&mut self) {
        for index in 0..self.bars.bars().len() {
            self.render_bar(index);
        }
    }

    /// Measures any reading the cache has not met yet and stamps it in place.
    ///
    /// Shaping is renderer-independent — the same string in the same style measures the same
    /// everywhere — so whichever bar has a live renderer speaks for all of them. With no live
    /// renderer nothing is measured. A render pass prepares its renderer before measuring, so
    /// the first frame and subsequent hit testing share measured geometry too.
    fn measure_bar_values(&mut self, modules: &mut [ModuleContent]) {
        #[cfg(test)]
        {
            self.bar_render_probe.measurements += 1;
        }
        // Throughput readings mint new strings indefinitely; the cache must not grow with them.
        // Starting over is the cheap answer: only the strings actually on screen are remeasured,
        // one shaping pass each.
        if self.bar_value_widths.len() > VALUE_WIDTH_CACHE_LIMIT {
            self.bar_value_widths.clear();
        }
        // The anchor is measured in the readings' own weight. The digits on the row are all
        // Semibold; a title's Medium moves an advance, not where the digit band sits.
        let style = value_measure_style(crate::shared::ui::FontWeight::Semibold);
        // Where this font inks its digits, once per style: the readings are digit-dominated, so
        // the digits' band is an anchor that is stable across every string actually drawn — and
        // it is the same kind of center the marks are composed to, which is what keeps a mark
        // and the words beside it on one optical line. All ten digits, so one quirky glyph
        // cannot tilt the band.
        if self.bar_text_anchor.is_none()
            && let Some(renderer) = self
                .bars
                .bars_mut()
                .iter_mut()
                .find_map(|bar| bar.surface.renderer.as_mut())
            && let Ok(center) = renderer.text_ink_center("0123456789", style)
        {
            self.bar_text_anchor = Some(center / style.size);
        }
        for module in modules.iter_mut() {
            for index in 0..module.readings.len() {
                if module.readings[index].width.is_some() {
                    continue;
                }
                let text = module.readings[index].text.clone();
                let weight = module.readings[index].weight;
                let Some(renderer) = self
                    .bars
                    .bars_mut()
                    .iter_mut()
                    .find_map(|bar| bar.surface.renderer.as_mut())
                else {
                    return;
                };
                let Ok(width) = renderer.text_width(&text, value_measure_style(weight)) else {
                    continue;
                };
                // Whole pixels with a hair of slack: each output draws at its own scale, and the
                // rounding there must never reintroduce the ellipsis this measurement exists to
                // prevent. The slack vanishes into the gap after the module.
                // Whole pixels and nothing more: the clipping insurance lives in the paint's
                // own box now, so a stored width past the ink was a plate wider than its words.
                let width = width.ceil();
                module.readings[index].width = Some(width);
                self.bar_value_widths.insert((text, weight), width);
            }
        }
    }

    /// One bar's geometry, which is the width and nothing else.
    ///
    /// Kept as a method rather than inlined at its three call sites so the geometry every path
    /// asks for is still built one way. It carried the time's measured width until the time
    /// became a module and took its measurement with it.
    ///
    /// Every path that asks where the bar's parts are goes through here, so a press, a hover and
    /// a frame cannot each place the row against a different edge.
    /// What a bar surface asks the compositor for, and what it reserves.
    ///
    /// Owners for the same reason [`Self::bar_layout`] and [`Self::bar_colors`] are: the two
    /// Wayland calls that use them cannot be reached by a test, so what a test can reach and what
    /// a surface is created with are held to one answer here instead.
    pub(super) fn bar_surface_size(&self) -> (u32, u32) {
        bar_size(self.bar_config.shape.margin, self.bar_config.shape.padding)
    }

    pub(super) fn bar_reserved_height(&self) -> i32 {
        bar_exclusive_zone(self.bar_config.shape.margin, self.bar_config.shape.padding)
    }

    pub(super) fn bar_layout(&self, width: f32) -> BarLayout {
        BarLayout::sized(width, self.bar_config.shape).with_text_anchor(self.bar_text_anchor)
    }

    /// The colours this bar paints with, which is the theme and the one thing the file says about
    /// it.
    ///
    /// A method for the same reason [`Self::bar_layout`] is one: every path that asks goes
    /// through here, so what a test can reach and what a frame is painted with cannot be two
    /// different answers. Resolved at the call rather than held, because the theme changes under
    /// a running shell and a held copy would keep painting the old one.
    pub(super) fn bar_colors(&self) -> BarColors {
        BarColors::resolve(&self.theme.palette, self.bar_config.shape.ground)
    }

    /// Applies a reloaded `bar.toml` configuration live without restarting the resident service.
    ///
    /// Reconfigures live layer-surface height and exclusive zone whenever margins or padding
    /// change the bar's reserved strip, refreshes newly enabled samplers, drops stale hover,
    /// and repaints only when the configuration actually changed.
    pub(super) fn adopt_bar_config(
        &mut self,
        next: crate::features::bar::config::BarConfig,
    ) -> bool {
        if next == self.bar_config {
            return false;
        }
        let previous_height = self.bar_reserved_height();
        let showed_battery = self.bar_config.shows(ModuleId::Battery);
        let showed_backlight = self.bar_config.shows(ModuleId::Backlight);
        self.bar_config = next;

        if self.bar_config.shows(ModuleId::Battery) {
            if !showed_battery {
                self.battery = battery::read();
            }
        } else {
            self.battery = None;
        }
        if self.bar_config.shows(ModuleId::Backlight) {
            if !showed_backlight {
                self.backlight_next_sample_at = None;
                self.request_backlight_snapshot();
            }
        } else {
            self.backlight = None;
        }
        if !self.bar_config.shows(ModuleId::WindowTitle) {
            self.window_title = None;
            self.focused_client = None;
        }

        let height_changed = self.bar_reserved_height() != previous_height;
        if height_changed {
            self.reconfigure_bar_surfaces();
        }
        self.bars.set_hover(None);
        self.bars.mark_all_dirty();
        if !height_changed || self.uses_synthetic_proxies() {
            self.try_render();
        }
        self.log
            .state("bar.toml", "bars adopted updated configuration");
        true
    }

    fn reconfigure_bar_surfaces(&mut self) {
        if self.uses_synthetic_proxies() {
            return;
        }
        let size = self.bar_surface_size();
        let reserved = self.bar_reserved_height();
        for bar in self.bars.bars() {
            if bar.surface.layer.is_null() || bar.surface.surface.is_null() {
                continue;
            }
            // SAFETY: each live bar owns its layer and wl_surface proxies for the lifetime of the bar.
            unsafe {
                layer_set_size(bar.surface.layer, size.0, size.1);
                layer_set_exclusive_zone(bar.surface.layer, reserved);
                surface_commit(bar.surface.surface);
            }
        }
    }

    fn render_bar(&mut self, index: usize) {
        let now = self.now();
        let Some(bar) = self.bars.bars().get(index) else {
            return;
        };
        let output_global = bar.output_global;
        let data = (self as *mut Self).cast();
        let listener = &self.frame_listener;
        let display = self.display;
        #[cfg(test)]
        let synthetic = self.uses_synthetic_proxies();
        let Some(bar) = self.bars.bars_mut().get_mut(index) else {
            return;
        };
        bar.surface.recover_stale_frame(now);
        #[cfg(test)]
        let prepared = if let Some(prepare) = self.bar_render_probe.prepare {
            self.bar_render_probe.before_frame = Some((
                self.bar_render_probe.preparations.get(),
                self.bar_render_probe.measurements,
            ));
            prepare(&mut bar.surface, now)
        } else {
            // SAFETY: tests without a hook only exercise surfaces that cannot render.
            unsafe {
                prepare_frame(
                    &mut bar.surface,
                    &mut self.egl,
                    display,
                    listener,
                    data,
                    now,
                )
            }
        };
        #[cfg(not(test))]
        let prepared = unsafe {
            prepare_frame(
                &mut bar.surface,
                &mut self.egl,
                display,
                listener,
                data,
                now,
            )
        };
        // SAFETY: the display owns this surface and the runtime outlives its frame listener.
        let (width, height) = match prepared {
            FramePrep::Skip => return,
            FramePrep::RendererLost => {
                let global = bar.output_global;
                self.log.error(
                    "bar.render",
                    "a status bar lost its renderer and was removed",
                );
                self.retire_bar_after_failure(global);
                return;
            }
            FramePrep::Ready { width, height } => (width, height),
        };
        let factor = bar.surface.scale.factor();
        let logical_width = bar.surface.width as f32;
        // Release the surface borrow before measuring: this frame's new renderer must be
        // available to populate the shared widths and text anchor, including on the first frame.
        let workspaces = self
            .bars
            .workspaces_for(&self.output_name(output_global), now);
        let mut arranged = self.bar_modules(workspaces);
        self.measure_bar_values(&mut arranged.left);
        self.measure_bar_values(&mut arranged.center);
        self.measure_bar_values(&mut arranged.right);
        let modules = arranged.modules();
        let colors = self.bar_colors();
        let layout = self.bar_layout(logical_width);
        let hover = self.bars.hover_for(output_global);
        let mut labels = Vec::new();
        let composed = layout.scene(modules, hover, factor, &mut labels, colors);
        #[cfg(test)]
        if synthetic {
            return;
        }
        // Named icons go through the same cache and decode worker every other icon in the shell
        // uses, so a tray icon is not a second icon pipeline. Resolved before the render list is
        // built, because requesting a decode needs the cache mutably and drawing only needs it
        // by reference.
        let tray_keys: Vec<Option<IconBitmapKey>> = composed
            .bitmap_slots
            .iter()
            .map(|(id, slot)| {
                let ModuleId::Tray(handle) = id else {
                    return None;
                };
                let item = self
                    .tray
                    .iter()
                    .find(|item| self.tray_handles.get(&item.key()) == Some(handle))?;
                let name = item.icon_name.clone()?;
                let size = (slot.width * factor).round().max(1.0) as u32;
                let key = IconBitmapKey {
                    desktop_entry: String::new(),
                    icon_name: name,
                    theme_dir: item.icon_theme_path.clone().unwrap_or_default(),
                    width: size,
                    height: size,
                };
                if self.icon_cache.contains_pixels(&key) {
                    self.icon_cache.touch(&key);
                } else if !self.icon_cache.contains_failure(&key)
                    && !self.icon_cache.contains_pending(&key)
                    && let Some(worker) = self.icons.as_ref()
                    && self.icon_cache.begin_request(key.clone(), 0)
                {
                    // One decode per key. A submission the queue refused is not in flight, so
                    // its mark comes back off — left on, the key could never be asked for
                    // again, and the fallback glyph would be permanent instead of momentary.
                    if worker.submit(IconRequest {
                        key: key.clone(),
                        generation: 0,
                    }) != Admission::Accepted
                    {
                        self.icon_cache.complete_request(&key, 0);
                    }
                }
                Some(key)
            })
            .collect();

        // The layout said where each bitmap goes; this fills those slots from the tray items
        // already held, which is why a module's content never has to carry an image.
        let icons: Vec<RenderIcon<'_>> = composed
            .bitmap_slots
            .iter()
            .zip(&tray_keys)
            .filter_map(|((id, slot), key)| {
                let ModuleId::Tray(handle) = id else {
                    return None;
                };
                let item = self
                    .tray
                    .iter()
                    .find(|item| self.tray_handles.get(&item.key()) == Some(handle))?;
                // A named icon is decoded into the shared cache and drawn from there, under the
                // key it was decoded for. An item that published raw pixels instead carries them
                // itself and has no name to key a texture on. The tray used to hand over the
                // key of one and the pixels of the other, so neither kind was ever drawn.
                let decoded = key.as_ref().and_then(|key| self.icon_cache.pixels(key));
                Some(RenderIcon {
                    bitmap: decoded.is_some().then_some(key.as_ref()).flatten(),
                    pixels: decoded.or(item.icon_pixels.as_ref()),
                    bounds: scaled_rect(*slot, factor),
                    clip: None,
                    fallback: IconGlyph {
                        rotation: 0.0,
                        content: ICON_FALLBACK,
                        visual_bounds: scaled_rect(*slot, factor),
                        style: TextStyle::new(
                            FontStack::SYMBOLS,
                            slot.height * factor,
                            CardColors::resolve(&self.theme.palette).text_muted,
                        ),
                    },
                })
            })
            .collect();
        let scene = RenderScene {
            shapes: &composed.shapes,
            text: &composed.text,
            icon_glyphs: &composed.icon_glyphs,
            icons: &icons,
            images: &[],
            editor_clip: None,
            confined_text: &[],
            underlays: &[],
            clipped_text: &[],
            scissored_text: &[],
            editor_overlays: &[],
            overlays: &[],
        };
        let bar = &mut self.bars.bars_mut()[index];
        let target = bar.surface.surface;
        // SAFETY: the bar renderer and surface were prepared for exactly this frame.
        let result = unsafe {
            bar.surface
                .renderer
                .as_mut()
                .expect("renderer exists")
                .render(target, width, height, scene)
        };
        if result.is_ok() {
            let global = bar.output_global;
            bar.surface.pacing.mark_render_succeeded();
            // A frame that drew settles any wait this output was under: the next failure, if
            // there is one, starts its backoff from the beginning again.
            self.bar_retries.remove(&global);
        } else {
            let global = bar.output_global;
            self.log.error(
                "bar.render",
                "a status bar could not be drawn and was removed",
            );
            self.retire_bar_after_failure(global);
        }
    }
}

/// What the bar tells the control center, which is where the pressed module sits and where the
/// bar itself ends.
///
/// The bar's own end goes because the panel cannot work it out: that process held the number as a
/// constant of its own, and a bar whose height a file decides makes a copy of it wrong the first
/// time somebody changes a margin — wrong in the way nobody reports, because a taller bar simply
/// opens the panel inside itself.
///
/// The end rides with the anchor rather than alone. Both are about where the press came from, and
/// a panel opened by the command has neither.
fn control_center_argv(
    executable: &str,
    anchor_x: Option<i32>,
    bar_bottom: i32,
    quick: Option<Quick>,
) -> Vec<String> {
    let mut argv = vec![executable.to_owned(), "controlcenter".to_owned()];
    if let Some(anchor_x) = anchor_x {
        argv.push(anchor_x.to_string());
        argv.push(bar_bottom.to_string());
    }
    if let Some(quick) = quick {
        // The card is last whatever came before it, and the parser tells it from a coordinate by
        // shape rather than by position: no card is written as a number.
        argv.push(quick.token().to_owned());
    }
    argv
}

#[cfg(test)]
#[derive(Default)]
pub(super) struct BarRenderProbe {
    preparations: std::cell::Cell<usize>,
    measurements: usize,
    prepare: Option<fn(&mut LayerSurface, Duration) -> FramePrep>,
    before_frame: Option<(usize, usize)>,
}

#[cfg(test)]
mod tests {
    use crate::platform::system_services::SystemServices;

    #[test]
    fn services_read_failure_bounds_poll_without_an_external_event() {
        let mut runtime =
            ResidentRuntime::new_with_notification_dbus(|_| Err("test".into())).unwrap();
        runtime.notification_service_retry.cancel();
        runtime.clock.arm(Duration::ZERO, Duration::from_secs(60));
        runtime
            .stats_timer
            .arm(Duration::ZERO, Duration::from_secs(60));
        runtime.hypr_retry_at = Instant::now() + Duration::from_secs(60);
        assert_eq!(runtime.bounded_timeout(5000), 5000);
        runtime.apply_services_snapshot(crate::platform::system_services_worker::Result {
            generation: runtime.services_generation,
            services: Err("transient read failure".into()),
        });
        assert!((0..=1000).contains(&runtime.bounded_timeout(5000)));
        runtime.started = Instant::now() - Duration::from_secs(2);
        assert_eq!(runtime.bounded_timeout(5000), 0);
        runtime.retry_services_snapshot(runtime.now());
        assert_eq!(runtime.bounded_timeout(5000), 5000);
    }

    #[test]
    fn services_read_retry_recovers_on_the_same_worker_without_a_dirty_event() {
        use crate::platform::system_services_worker::SystemServicesWorker;
        use crate::platform::wake::probe::woken_within;
        let mut runtime =
            ResidentRuntime::new_with_notification_dbus(|_| Err("test".into())).unwrap();
        let (seen_tx, seen_rx) = mpsc::channel();
        let (answer_tx, answer_rx) = mpsc::channel();
        runtime.services_worker = Some(
            SystemServicesWorker::with_reader(move || {
                move |demand| {
                    seen_tx.send(demand).unwrap();
                    answer_rx.recv_timeout(Duration::from_secs(2)).unwrap()
                }
            })
            .unwrap(),
        );
        runtime.services.name = Some("retained".into());
        runtime.services_connected(Duration::ZERO);
        let first = seen_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let fd = runtime.services_worker.as_ref().unwrap().fd();
        answer_tx.send(Err("transient".into())).unwrap();
        assert!(woken_within(fd, Duration::from_secs(2)));
        let result = runtime
            .services_worker
            .as_ref()
            .unwrap()
            .drain()
            .pop()
            .unwrap();
        runtime.apply_services_snapshot_at(result, Duration::ZERO);
        assert_eq!(runtime.services.name.as_deref(), Some("retained"));
        assert!(!*runtime.services_dirty);
        runtime.retry_services_snapshot(Duration::from_millis(999));
        assert!(seen_rx.try_recv().is_err());
        assert!(runtime.pending_services.is_none());
        runtime.retry_services_snapshot(Duration::from_secs(1));
        assert_eq!(seen_rx.recv_timeout(Duration::from_secs(2)).unwrap(), first);
        runtime.retry_services_snapshot(Duration::from_secs(1));
        assert_eq!(
            runtime
                .services_snapshot_retry
                .remaining(Duration::from_secs(1)),
            None
        );
        assert!(runtime.pending_services.is_none());
        assert_eq!(runtime.services_worker.as_ref().unwrap().fd(), fd);
        answer_tx
            .send(Ok(SystemServices {
                name: Some("recovered".into()),
                ..SystemServices::default()
            }))
            .unwrap();
        assert!(woken_within(fd, Duration::from_secs(2)));
        runtime.drain_system_services();
        assert_eq!(runtime.services.name.as_deref(), Some("recovered"));
        assert_eq!(
            runtime
                .services_snapshot_retry
                .remaining(Duration::from_secs(1)),
            None
        );
    }

    #[test]
    fn radio_backlog_is_bounded_and_bus_loss_retires_it_and_its_replies() {
        use crate::platform::system_services_worker::{RadioAction, Result as Snapshot};
        let mut runtime =
            ResidentRuntime::new_with_notification_dbus(|_| Err("test".into())).unwrap();
        for _ in 0..8 {
            runtime.queue_radio_action(RadioAction::Wireless);
        }
        let generation = runtime.services_generation;
        runtime.queue_radio_action(RadioAction::Bluetooth);
        assert_eq!(runtime.pending_radio.len(), 8);
        assert_eq!(
            runtime.services_generation, generation,
            "rejected input has no generation"
        );
        assert!(
            runtime
                .pending_radio
                .iter()
                .all(|(_, action)| *action == RadioAction::Wireless)
        );
        runtime.drop_system_bus();
        assert!(runtime.pending_radio.is_empty());
        runtime.apply_services_snapshot(Snapshot {
            generation,
            services: Ok(SystemServices {
                wireless_enabled: Some(true),
                ..SystemServices::default()
            }),
        });
        assert_eq!(runtime.services.wireless_enabled, None);
        assert!(runtime.pending_services.is_none());
    }

    #[test]
    fn radio_clicks_without_a_bus_do_not_replay_on_a_future_connection() {
        let mut runtime =
            ResidentRuntime::new_with_notification_dbus(|_| Err("test".into())).unwrap();
        runtime.services.wireless_enabled = Some(true);
        runtime.services.bluetooth = Some(system_services::BluetoothState::Powered);
        runtime.toggle_wireless_radio();
        runtime.toggle_bluetooth_radio();
        assert!(runtime.pending_radio.is_empty());
    }

    #[test]
    fn services_read_retry_backs_off_and_success_resets_it() {
        use crate::platform::system_services_worker::Result as Snapshot;
        let mut runtime =
            ResidentRuntime::new_with_notification_dbus(|_| Err("test".into())).unwrap();
        let mut now = Duration::ZERO;
        for seconds in [1, 2, 4, 8, 16, 30, 30] {
            runtime.apply_services_snapshot_at(
                Snapshot {
                    generation: runtime.services_generation,
                    services: Err("transient".into()),
                },
                now,
            );
            let delay = Duration::from_secs(seconds);
            assert_eq!(runtime.services_snapshot_retry.remaining(now), Some(delay));
            now += delay;
            runtime.retry_services_snapshot(now);
            assert_eq!(runtime.services_snapshot_retry.remaining(now), None);
            assert_eq!(
                runtime.pending_services.unwrap().generation,
                runtime.services_generation
            );
            runtime.pending_services = None; // Model admission to the existing worker.
        }
        runtime.apply_services_snapshot_at(
            Snapshot {
                generation: runtime.services_generation,
                services: Ok(SystemServices::default()),
            },
            now,
        );
        runtime.apply_services_snapshot_at(
            Snapshot {
                generation: runtime.services_generation,
                services: Err("later failure".into()),
            },
            now,
        );
        assert_eq!(
            runtime.services_snapshot_retry.remaining(now),
            Some(Duration::from_secs(1))
        );
    }

    #[test]
    fn services_read_retry_is_superseded_by_new_demand_and_bus_loss() {
        use crate::platform::system_services_worker::Result as Snapshot;
        let mut runtime =
            ResidentRuntime::new_with_notification_dbus(|_| Err("test".into())).unwrap();
        let old = runtime.services_generation;
        runtime.services.name = Some("retained".into());
        runtime.apply_services_snapshot_at(
            Snapshot {
                generation: old,
                services: Err("transient".into()),
            },
            Duration::ZERO,
        );
        *runtime.services_dirty = true;
        runtime.refresh_system_services();
        let latest = runtime.pending_services.unwrap();
        assert_eq!(
            runtime.services_snapshot_retry.remaining(Duration::ZERO),
            None
        );
        runtime.apply_services_snapshot_at(
            Snapshot {
                generation: old,
                services: Err("stale".into()),
            },
            Duration::ZERO,
        );
        assert_eq!(
            runtime.services_snapshot_retry.remaining(Duration::ZERO),
            None
        );
        runtime.apply_services_snapshot_at(
            Snapshot {
                generation: latest.generation,
                services: Err("current".into()),
            },
            Duration::ZERO,
        );
        let deadline = runtime.services_snapshot_retry.remaining(Duration::ZERO);
        runtime.apply_services_snapshot_at(
            Snapshot {
                generation: old,
                services: Ok(SystemServices::default()),
            },
            Duration::ZERO,
        );
        assert_eq!(
            runtime.services_snapshot_retry.remaining(Duration::ZERO),
            deadline
        );
        runtime.apply_services_snapshot_at(
            Snapshot {
                generation: old,
                services: Err("stale".into()),
            },
            Duration::from_secs(10),
        );
        assert_eq!(
            runtime.services_snapshot_retry.remaining(Duration::ZERO),
            deadline
        );
        runtime.drop_system_bus();
        runtime.apply_services_snapshot_at(
            Snapshot {
                generation: latest.generation,
                services: Err("lost bus".into()),
            },
            Duration::from_secs(10),
        );
        runtime.retry_services_snapshot(Duration::from_secs(60));
        assert_eq!(runtime.services.name.as_deref(), Some("retained"));
        assert_eq!(
            runtime.services_snapshot_retry.remaining(Duration::ZERO),
            None
        );
        assert!(runtime.pending_services.is_none());
    }

    #[test]
    fn services_startup_and_reconnect_queue_without_waiting_for_reader() {
        use crate::platform::system_services_worker::SystemServicesWorker;
        let mut runtime =
            ResidentRuntime::new_with_notification_dbus(|_| Err("test".into())).unwrap();
        let (seen_tx, seen_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let mut release_rx = Some(release_rx);
        let completed = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let finished = completed.clone();
        runtime.services_worker_start = Some(Box::new(move || {
            let seen_tx = seen_tx.clone();
            let release_rx = release_rx.take().unwrap();
            let finished = finished.clone();
            SystemServicesWorker::with_reader(move || {
                move |demand| {
                    seen_tx.send(demand).unwrap();
                    let released = release_rx.recv_timeout(Duration::from_secs(2));
                    finished.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    released.map_err(|error| error.to_string())?;
                    Ok(SystemServices::default())
                }
            })
        }));
        runtime.services_connected(Duration::ZERO);
        let first = seen_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let fd = runtime.services_worker.as_ref().unwrap().fd();
        runtime.drop_system_bus();
        runtime.services_connected(Duration::ZERO);
        assert_eq!(runtime.services_worker.as_ref().unwrap().fd(), fd);
        assert!(runtime.pending_services.is_none());
        assert_ne!(first.generation, runtime.services_generation);
        // Both resident transitions returned while the reader still waits for permission.
        assert_eq!(completed.load(std::sync::atomic::Ordering::SeqCst), 0);
        release_tx.send(()).unwrap();
        let second = seen_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(second.generation, runtime.services_generation);
        release_tx.send(()).unwrap();
    }

    #[test]
    fn services_worker_start_retries_on_healthy_bus_and_keeps_latest_demand() {
        use crate::platform::system_services_worker::SystemServicesWorker;
        let mut runtime =
            ResidentRuntime::new_with_notification_dbus(|_| Err("test".into())).unwrap();
        let attempts = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = attempts.clone();
        let (seen_tx, seen_rx) = mpsc::channel();
        runtime.services_worker_start = Some(Box::new(move || {
            count.set(count.get() + 1);
            if count.get() == 1 {
                return Err("injected start failure".into());
            }
            let seen_tx = seen_tx.clone();
            SystemServicesWorker::with_reader(move || {
                move |demand| {
                    seen_tx.send(demand).unwrap();
                    Ok(SystemServices::default())
                }
            })
        }));
        runtime.services_connected(Duration::ZERO);
        assert_eq!(attempts.get(), 1);
        assert_eq!(
            runtime.services_worker_retry.remaining(Duration::ZERO),
            Some(Duration::from_secs(1))
        );
        assert!((0..=1000).contains(&runtime.bounded_timeout(-1)));
        *runtime.services_dirty = true;
        runtime.refresh_system_services();
        let latest = runtime.pending_services.unwrap();
        runtime.ensure_services_worker(Duration::from_millis(999), true);
        assert_eq!(attempts.get(), 1);
        runtime.ensure_services_worker(Duration::from_secs(1), true);
        assert_eq!(
            seen_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            latest
        );
        assert!(runtime.pending_services.is_none());
        runtime.ensure_services_worker(Duration::from_secs(30), true);
        assert_eq!(attempts.get(), 2);
        runtime.services.name = Some("retained".into());
        runtime.apply_services_snapshot(crate::platform::system_services_worker::Result {
            generation: latest.generation.wrapping_sub(1),
            services: Ok(SystemServices::default()),
        });
        assert_eq!(runtime.services.name.as_deref(), Some("retained"));
        runtime.apply_services_snapshot(crate::platform::system_services_worker::Result {
            generation: latest.generation,
            services: Err("unavailable".into()),
        });
        assert_eq!(runtime.services.name.as_deref(), Some("retained"));
        runtime.apply_services_snapshot(crate::platform::system_services_worker::Result {
            generation: latest.generation,
            services: Ok(SystemServices {
                name: Some("current".into()),
                ..SystemServices::default()
            }),
        });
        assert_eq!(runtime.services.name.as_deref(), Some("current"));
        runtime.drop_system_bus();
        runtime.apply_services_snapshot(crate::platform::system_services_worker::Result {
            generation: latest.generation,
            services: Ok(SystemServices::default()),
        });
        assert_eq!(runtime.services.name.as_deref(), Some("current"));
    }

    #[test]
    fn services_worker_retry_is_cancelled_while_bus_is_absent() {
        let mut runtime =
            ResidentRuntime::new_with_notification_dbus(|_| Err("test".into())).unwrap();
        runtime.services_worker_start = Some(Box::new(|| Err("injected".into())));
        runtime.services_connected(Duration::ZERO);
        runtime.drop_system_bus();
        runtime.ensure_services_worker(Duration::from_secs(10), false);
        assert_eq!(
            runtime.services_worker_retry.remaining(Duration::ZERO),
            None
        );
        runtime.services_connected(Duration::from_secs(10));
        assert!(runtime.pending_services.is_some());
        assert_eq!(
            runtime
                .services_worker_retry
                .remaining(Duration::from_secs(10)),
            Some(Duration::from_secs(1))
        );
    }

    use crate::platform::wayland::wl_callback;
    fn render_test_runtime() -> ResidentRuntime {
        let mut runtime =
            ResidentRuntime::new_with_notification_dbus(|_| Err("synthetic test".into())).unwrap();
        runtime.synthetic_proxies = true;
        runtime.bars.push(Bar {
            output_global: 7,
            surface: LayerSurface {
                surface: std::ptr::NonNull::<wl_surface>::dangling().as_ptr(),
                configured: true,
                width: 1920,
                height: 42,
                ..LayerSurface::default()
            },
        });
        runtime
    }

    #[test]
    fn skipped_bar_frames_do_not_prepare_modules() {
        let mut counts = Vec::new();
        for case in [
            "clean",
            "unconfigured",
            "zero-width",
            "zero-height",
            "blocked",
        ] {
            let mut runtime = render_test_runtime();
            let surface = &mut runtime.bars.bars_mut()[0].surface;
            if case != "clean" {
                surface.pacing.mark_dirty();
            }
            match case {
                "unconfigured" => surface.configured = false,
                "zero-width" => surface.width = 0,
                "zero-height" => surface.height = 0,
                "blocked" => {
                    surface.pacing.mark_frame_submitted();
                    surface.frame = std::ptr::NonNull::<wl_callback>::dangling().as_ptr();
                    // Explicit future timestamp keeps this bounded workload non-starved.
                    surface.frame_submitted_at = Some(Duration::MAX);
                }
                _ => {}
            }
            for _ in 0..64 {
                runtime.render_bar(0);
            }
            let prepared = runtime.bar_render_probe.preparations.get();
            let measured = runtime.bar_render_probe.measurements;
            eprintln!("{case}: attempts=64 preparations={prepared} measurement_passes={measured}");
            counts.push((case, prepared, measured));
            assert_eq!(
                runtime.bars.bars()[0].surface.pacing.is_dirty(),
                case != "clean"
            );
        }
        assert!(
            counts
                .iter()
                .all(|(_, prepared, measured)| (*prepared, *measured) == (0, 0)),
            "{counts:?}"
        );
    }

    #[test]
    fn eligible_bar_prepares_frame_before_module_measurement() {
        for starved in [false, true] {
            let mut runtime = render_test_runtime();
            let surface = &mut runtime.bars.bars_mut()[0].surface;
            surface.pacing.mark_dirty();
            if starved {
                surface.pacing.mark_frame_submitted();
                surface.frame = std::ptr::NonNull::<wl_callback>::dangling().as_ptr();
                surface.frame_submitted_at = Some(Duration::ZERO);
                runtime.started = Instant::now() - Duration::from_secs(1);
            }
            runtime.bar_render_probe.prepare = Some(|surface, now| {
                assert!(
                    surface.can_render(),
                    "stale recovery must precede preparation"
                );
                assert!(
                    surface.frame_submitted_at.is_none(),
                    "recovery must consume its deadline"
                );
                surface.pacing.mark_frame_submitted();
                if surface.frame.is_null() {
                    surface.frame_submitted_at = Some(now);
                }
                FramePrep::Ready {
                    width: 1920,
                    height: 42,
                }
            });
            runtime.render_bar(0);
            assert_eq!(runtime.bar_render_probe.before_frame, Some((0, 0)));
            assert_eq!(runtime.bar_render_probe.preparations.get(), 1);
            assert_eq!(runtime.bar_render_probe.measurements, 3);
            assert_eq!(
                !runtime.bars.bars()[0].surface.frame.is_null(),
                starved,
                "a recovery must retain its outstanding callback"
            );
            // The synthetic seam stops before GPU submission; only a successful draw clears dirt.
            assert!(runtime.bars.bars()[0].surface.pacing.is_dirty());
        }
    }

    #[test]
    fn bar_renderer_failure_retires_output_without_module_preparation() {
        let mut runtime = render_test_runtime();
        runtime.bars.bars_mut()[0].surface.pacing.mark_dirty();
        runtime.bar_render_probe.prepare = Some(|surface, _| {
            assert!(surface.can_render());
            FramePrep::RendererLost
        });
        runtime.render_bar(0);
        assert!(runtime.bars.bars().is_empty());
        assert!(runtime.bar_retries.contains_key(&7));
        assert_eq!(runtime.bar_render_probe.preparations.get(), 0);
        assert_eq!(runtime.bar_render_probe.measurements, 0);
    }

    /// The bar tells the control center where it ends, and the panel is parsed back out of it.
    ///
    /// Held against the parser rather than against a string, because the two are the contract:
    /// an argument list nobody can read back is the same as not sending it.
    #[test]
    fn the_bar_tells_the_control_center_where_it_ends() {
        use crate::cli::{Command, parse};

        let argv = control_center_argv("/w", Some(1620), 54, Some(Quick::Brightness));
        assert_eq!(
            parse(argv[1..].to_vec()),
            Ok(Command::ControlCenter {
                anchor_x: Some(1620),
                bar_bottom: Some(54),
                quick: Some(Quick::Brightness),
            })
        );

        // A taller bar sends a different end, which is the whole point of sending it at all.
        let taller = control_center_argv("/w", Some(1620), 96, None);
        assert_eq!(
            parse(taller[1..].to_vec()),
            Ok(Command::ControlCenter {
                anchor_x: Some(1620),
                bar_bottom: Some(96),
                quick: None,
            })
        );

        // Nothing pressed it: no anchor and no end, because neither is about a bar.
        let bare = control_center_argv("/w", None, 54, Some(Quick::Wifi));
        assert_eq!(
            parse(bare[1..].to_vec()),
            Ok(Command::ControlCenter {
                anchor_x: None,
                bar_bottom: None,
                quick: Some(Quick::Wifi),
            })
        );
    }

    use super::*;

    #[test]
    fn each_change_in_what_this_shell_can_hear_is_said_once_and_no_more() {
        use AudioHealth::{Absent, Degraded, Full};

        // A shell that connects properly says nothing: this log is not a record of it working.
        assert_eq!(audio_news(Full, Full), None);
        // Losing the session manager for a helper process is the state that existed and was
        // invisible, which is the whole reason for three of these rather than two.
        assert_eq!(audio_news(Degraded, Full), Some(Degraded));
        // And having said it, the retry five seconds later says nothing more.
        assert_eq!(audio_news(Degraded, Degraded), None);
        assert_eq!(audio_news(Absent, Absent), None);
        // Every other move is news, in both directions.
        assert_eq!(audio_news(Absent, Degraded), Some(Absent));
        assert_eq!(audio_news(Full, Absent), Some(Full));
        assert_eq!(audio_news(Full, Degraded), Some(Full));
    }
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, mpsc};

    /// Hands the parked compositor reading to the worker the way the resident loop does.
    ///
    /// Admission never blocks the resident thread, so a worker that holds its request lock at
    /// that moment, as it does on every turn of its own loop, refuses the handover and raises its
    /// wake instead; the loop's drain then submits the parked reading again. A test that assumes
    /// the first attempt landed races the worker thread rather than testing the bar.
    fn hand_over_parked_hypr_demand(runtime: &mut ResidentRuntime) {
        use crate::platform::wake::probe::woken_within;

        let fd = runtime.hypr_worker.as_ref().expect("started worker").fd();
        let deadline = Instant::now() + Duration::from_secs(2);
        while runtime.pending_hypr_demand.is_some() && Instant::now() < deadline {
            assert!(
                woken_within(fd, Duration::from_secs(2)),
                "a refused handover raises the wake"
            );
            runtime.drain_hypr_snapshots();
        }
        assert!(runtime.pending_hypr_demand.is_none());
    }

    #[test]
    fn an_unfocused_window_move_reconciles_occupancy_without_a_focus_event() {
        let mut runtime = ResidentRuntime::isolated();
        runtime.hypr_sockets = Some(SocketPaths {
            request: "/nonexistent/socket".into(),
            event: "/nonexistent/events".into(),
        });
        const MONITORS: &str = r#"[{"name":"DP-1","focused":true,"activeWorkspace":{"id":3}}]"#;
        const BEFORE: &str = r#"[{"id":1,"name":"1","monitor":"DP-1","windows":1},
            {"id":2,"name":"2","monitor":"DP-1","windows":0},
            {"id":3,"name":"3","monitor":"DP-1","windows":1}]"#;
        const AFTER: &str = r#"[{"id":1,"name":"1","monitor":"DP-1","windows":0},
            {"id":2,"name":"2","monitor":"DP-1","windows":1},
            {"id":3,"name":"3","monitor":"DP-1","windows":1}]"#;
        runtime
            .bars
            .adopt_workspaces(BEFORE, MONITORS, Some("DP-1"), Duration::ZERO);
        let events: Vec<_> = ["movewindow>>abc,2", "movewindowv2>>abc,2,two"]
            .into_iter()
            .filter_map(hyprland_ipc::classify)
            .collect();
        runtime.handle_compositor_events(&events);
        assert_eq!(
            runtime
                .pending_hypr_demand
                .as_ref()
                .map(|demand| demand.kind),
            Some(SnapshotKind::Full)
        );
        runtime.hypr_worker_start = Some(Box::new(|| {
            HyprlandSnapshotWorker::with_test_requester(Box::new(|_, command| {
                Some(
                    match command {
                        "j/monitors" => MONITORS,
                        "j/workspaces" => AFTER,
                        _ => panic!("unexpected request: {command}"),
                    }
                    .into(),
                )
            }))
        }));
        runtime.ensure_hypr_worker(Duration::ZERO);
        hand_over_parked_hypr_demand(&mut runtime);
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            runtime.drain_hypr_snapshots();
            let workspaces = runtime.bars.workspaces_for("DP-1", Duration::ZERO);
            if workspaces
                .iter()
                .find(|workspace| workspace.id == 2)
                .unwrap()
                .windows
                == 1
            {
                assert_eq!(
                    workspaces
                        .iter()
                        .find(|workspace| workspace.id == 1)
                        .unwrap()
                        .windows,
                    0
                );
                assert_eq!(
                    workspaces
                        .iter()
                        .find(|workspace| workspace.focused)
                        .unwrap()
                        .id,
                    3
                );
                break;
            }
            assert!(Instant::now() < until, "occupancy was never reconciled");
            std::thread::yield_now();
        }
    }

    /// A reading the compositor never answered must be asked for again. Nothing else will:
    /// the event stream stays connected after a failed request, so no further event need arrive.
    ///
    /// The settlement rule is the sharp edge. A monitors reading never asked for the workspaces
    /// a full reading owes, so letting it clear that debt would strand them for good.
    #[test]
    fn an_unanswered_reading_is_owed_until_a_reading_that_covers_it_arrives() {
        let mut runtime = ResidentRuntime::isolated();
        runtime.hypr_sockets = Some(SocketPaths {
            request: "/nonexistent/.socket.sock".into(),
            event: "/nonexistent/.socket2.sock".into(),
        });
        runtime.hypr_retry_at = Instant::now() + Duration::from_secs(60);
        let (seen_tx, seen_rx) = mpsc::channel();
        runtime.hypr_worker_start = Some(Box::new(move || {
            let seen_tx = seen_tx.clone();
            HyprlandSnapshotWorker::with_test_requester(Box::new(move |_, command| {
                seen_tx.send(command.to_owned()).expect("test receiver");
                None
            }))
        }));
        runtime.ensure_hypr_worker(Duration::ZERO);
        assert!(runtime.hypr_worker.is_some());

        // Urgency is a hint the bar can afford to miss, so it owes nothing.
        runtime.owe_snapshot_recovery(SnapshotKind::Urgent, Duration::ZERO);
        assert_eq!(runtime.pending_hypr_recovery, None);
        assert_eq!(runtime.hypr_snapshot_retry.remaining(Duration::ZERO), None);

        runtime.owe_snapshot_recovery(SnapshotKind::Monitors, Duration::ZERO);
        assert_eq!(runtime.pending_hypr_recovery, Some(SnapshotKind::Monitors));
        assert_eq!(
            runtime.hypr_snapshot_retry.remaining(Duration::ZERO),
            Some(Duration::from_secs(1))
        );
        // The loop cannot sleep past the reading it still owes.
        assert!((0..=1_000).contains(&runtime.bounded_timeout(-1)));

        // Two failures owe the wider reading, and the narrower answer does not settle it.
        runtime.owe_snapshot_recovery(SnapshotKind::Full, Duration::ZERO);
        assert_eq!(runtime.pending_hypr_recovery, Some(SnapshotKind::Full));
        runtime.settle_snapshot_recovery(SnapshotKind::Monitors);
        assert_eq!(runtime.pending_hypr_recovery, Some(SnapshotKind::Full));

        runtime.retry_hypr_snapshot(Duration::from_millis(999));
        assert!(runtime.hypr_snapshot_retry.is_due(Duration::from_secs(1)));

        runtime.retry_hypr_snapshot(Duration::from_secs(1));
        hand_over_parked_hypr_demand(&mut runtime);
        assert_eq!(seen_rx.recv().expect("re-asked monitors"), "j/monitors");
        assert_eq!(seen_rx.recv().expect("re-asked workspaces"), "j/workspaces");

        // The reading that covers it settles the debt and forgets the accumulated delay.
        runtime.settle_snapshot_recovery(SnapshotKind::Full);
        assert_eq!(runtime.pending_hypr_recovery, None);
        runtime.owe_snapshot_recovery(SnapshotKind::Full, Duration::ZERO);
        assert_eq!(
            runtime.hypr_snapshot_retry.remaining(Duration::ZERO),
            Some(Duration::from_secs(1))
        );
    }

    /// A snapshot worker that fails to start must not end workspace updates for the life of the
    /// process. The compositor retry cannot recover it — that returns early while the event
    /// stream is connected, which is exactly the state a failed start leaves behind — so the
    /// worker owns its own bounded recovery, and the reading raised meanwhile waits for it.
    #[test]
    fn a_failed_compositor_worker_recovers_and_takes_the_queued_reading() {
        let mut runtime = ResidentRuntime::isolated();
        runtime.hypr_sockets = Some(SocketPaths {
            request: "/nonexistent/.socket.sock".into(),
            event: "/nonexistent/.socket2.sock".into(),
        });
        // Pushed out so only the worker's own recovery can bound the poll below.
        runtime.hypr_retry_at = Instant::now() + Duration::from_secs(60);
        let attempts = Arc::new(AtomicUsize::new(0));
        let (seen_tx, seen_rx) = mpsc::channel();
        runtime.hypr_worker_start = Some(Box::new({
            let attempts = Arc::clone(&attempts);
            move || {
                if attempts.fetch_add(1, Ordering::Relaxed) < 1 {
                    return Err("injected start failure".into());
                }
                let seen_tx = seen_tx.clone();
                HyprlandSnapshotWorker::with_test_requester(Box::new(move |_, command| {
                    seen_tx.send(command.to_owned()).expect("test receiver");
                    None
                }))
            }
        }));

        runtime.ensure_hypr_worker(Duration::ZERO);
        assert!(runtime.hypr_worker.is_none());
        assert_eq!(
            runtime.hypr_worker_retry.remaining(Duration::ZERO),
            Some(Duration::from_secs(1))
        );
        // The loop cannot sleep past the attempt it is waiting for.
        assert!((0..=1_000).contains(&runtime.bounded_timeout(-1)));

        // A compositor event arriving without a worker parks its reading rather than taking it
        // on this thread, and does not attempt a start of its own.
        runtime.handle_compositor_events(&[HyprEvent::StateChanged]);
        assert!(runtime.pending_hypr_demand.is_some());
        assert_eq!(attempts.load(Ordering::Relaxed), 1);

        runtime.retry_hypr_worker(Duration::from_millis(999));
        assert_eq!(attempts.load(Ordering::Relaxed), 1);

        runtime.retry_hypr_worker(Duration::from_secs(1));
        assert_eq!(attempts.load(Ordering::Relaxed), 2);
        assert!(runtime.hypr_worker.is_some());
        hand_over_parked_hypr_demand(&mut runtime);
        assert_eq!(seen_rx.recv().expect("monitors reading"), "j/monitors");
        assert_eq!(seen_rx.recv().expect("workspaces reading"), "j/workspaces");
        // A started worker forgets the accumulated delay, not just the deadline.
        assert_eq!(runtime.hypr_worker_retry.remaining(Duration::ZERO), None);
        runtime.hypr_worker_retry.failed(Duration::ZERO);
        assert_eq!(
            runtime.hypr_worker_retry.remaining(Duration::ZERO),
            Some(Duration::from_secs(1))
        );
    }

    #[test]
    fn worker_creation_retries_once_per_deadline_and_submits_latest_demand() {
        let mut runtime = ResidentRuntime::isolated();
        let attempts = Arc::new(AtomicUsize::new(0));
        let (seen_tx, seen_rx) = mpsc::channel();
        runtime.audio_worker_start = Some(Box::new({
            let attempts = Arc::clone(&attempts);
            move || {
                if attempts.fetch_add(1, Ordering::Relaxed) < 2 {
                    return Err("injected start failure".into());
                }
                let seen_tx = seen_tx.clone();
                AudioSnapshotWorker::with_reader(Box::new(move |demand| {
                    seen_tx.send(demand).expect("test receiver");
                    AudioState::default()
                }))
            }
        }));

        runtime.request_audio_refresh();
        runtime.ensure_audio_worker(Duration::ZERO);
        assert!((0..=1_000).contains(&runtime.bounded_timeout(-1)));
        runtime.request_audio_refresh();
        runtime.retry_audio_worker(Duration::from_millis(999));
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
        runtime.retry_audio_worker(Duration::from_secs(1));
        runtime.request_audio_refresh();
        runtime.retry_audio_worker(Duration::from_secs(2));
        assert_eq!(attempts.load(Ordering::Relaxed), 2);
        runtime.retry_audio_worker(Duration::from_secs(3));
        let latest = seen_rx.recv().expect("latest demand submitted");
        assert_eq!(latest.generation, runtime.audio_generation);
        assert_eq!(latest.connection_epoch, runtime.audio_connection_epoch);
        assert_eq!(attempts.load(Ordering::Relaxed), 3);
        assert!(runtime.pending_audio_refresh.is_none());

        runtime.apply_audio_snapshot(AudioSnapshotResult {
            demand: latest,
            state: AudioState::default(),
        });
        runtime.audio_worker.take();
        runtime.audio_worker_start = Some(Box::new(|| Err("again".into())));
        runtime.request_audio_refresh();
        runtime.ensure_audio_worker(Duration::from_secs(3));
        assert_eq!(
            runtime.audio_worker_retry.remaining(Duration::from_secs(3)),
            Some(Duration::from_secs(1))
        );
    }

    #[test]
    fn deferred_mute_clicks_keep_both_endpoints_and_ignore_older_feedback() {
        use crate::platform::audio_worker::EndpointChange;
        let mut runtime = ResidentRuntime::isolated();
        runtime.audio.sink.available = true;
        runtime.audio.source.available = true;
        runtime.toggle_endpoint_mute(audio::Direction::Output);
        assert!(runtime.audio.sink.muted, "feedback must be immediate");
        let old = runtime.pending_audio_refresh.unwrap();
        runtime.toggle_endpoint_mute(audio::Direction::Output);
        runtime.toggle_endpoint_mute(audio::Direction::Input);
        assert!(!runtime.audio.sink.muted);
        assert!(runtime.audio.source.muted);
        let latest = runtime.pending_audio_refresh.unwrap();
        assert_eq!(
            latest.request,
            AudioRequest::Set {
                output: EndpointChange {
                    volume: None,
                    muted: Some(false)
                },
                input: EndpointChange {
                    volume: None,
                    muted: Some(true)
                },
            }
        );
        runtime.apply_audio_snapshot(AudioSnapshotResult {
            demand: old,
            state: AudioState::default(),
        });
        assert!(runtime.audio_write_outstanding);
        assert!(runtime.audio.source.muted);
        assert_eq!(runtime.pending_audio_refresh, Some(latest));
    }

    #[test]
    fn refused_backend_write_reconciles_and_reenables_external_updates() {
        let mut runtime = ResidentRuntime::isolated();
        let authoritative = AudioState {
            sink: audio::Endpoint {
                volume: 35,
                muted: false,
                available: true,
            },
            ..AudioState::default()
        };
        runtime.audio = authoritative;
        runtime.toggle_endpoint_mute(audio::Direction::Output);
        assert!(runtime.audio.sink.muted);
        let admitted = runtime.pending_audio_refresh.take().unwrap();
        // A failed setter is followed by an authoritative query, never assumed successful.
        runtime.apply_audio_snapshot(AudioSnapshotResult {
            demand: admitted,
            state: authoritative,
        });
        assert_eq!(runtime.audio, authoritative);
        assert!(!runtime.audio_write_outstanding);
        runtime.request_audio_refresh();
        assert!(matches!(
            runtime.pending_audio_refresh.unwrap().request,
            AudioRequest::Sample
        ));
    }

    #[test]
    fn invalidations_during_a_write_owe_one_trailing_authoritative_read() {
        let mut runtime = ResidentRuntime::isolated();
        runtime.queue_audio_request(AudioRequest::volume(audio::Direction::Output, 70));
        let generation = runtime.audio_generation;
        for _ in 0..10 {
            runtime.request_audio_refresh();
        }
        assert_eq!(
            runtime.audio_generation, generation,
            "no query may race the writes"
        );
        assert!(runtime.audio_refresh_deferred);
        let write = runtime.pending_audio_refresh.take().unwrap();
        runtime.apply_audio_snapshot(AudioSnapshotResult {
            demand: write,
            state: AudioState::default(),
        });
        assert!(!runtime.audio_write_outstanding);
        assert!(!runtime.audio_refresh_deferred);
        let trailing = runtime
            .pending_audio_refresh
            .take()
            .expect("deferred event must be read");
        assert!(matches!(trailing.request, AudioRequest::Sample));
        assert_eq!(trailing.generation, generation + 1);
        let external = AudioState {
            sink: audio::Endpoint {
                volume: 70,
                available: true,
                muted: true,
            },
            ..AudioState::default()
        };
        runtime.apply_audio_snapshot(AudioSnapshotResult {
            demand: trailing,
            state: external,
        });
        assert_eq!(
            runtime.audio, external,
            "change after the write's query must not disappear"
        );
        assert!(
            runtime.pending_audio_refresh.is_none(),
            "no self-sustaining refresh loop"
        );
        runtime.apply_audio_snapshot(AudioSnapshotResult {
            demand: write,
            state: AudioState::default(),
        });
        assert_eq!(runtime.audio, external);
        assert_eq!(runtime.audio_generation, trailing.generation);
    }

    #[test]
    fn losing_audio_during_a_write_allows_a_fresh_authoritative_read() {
        let mut runtime = ResidentRuntime::isolated();
        runtime.queue_audio_request(AudioRequest::volume(audio::Direction::Output, 70));
        let stale = runtime.pending_audio_refresh.expect("pending write");
        assert!(runtime.audio_write_outstanding);
        runtime.request_audio_refresh();
        assert!(runtime.audio_refresh_deferred);
        runtime.lose_audio_connection();
        assert!(!runtime.audio_write_outstanding);
        assert!(!runtime.audio_refresh_deferred);
        runtime.request_audio_refresh();
        let fresh = runtime
            .pending_audio_refresh
            .expect("reconnection can read again");
        assert!(matches!(fresh.request, AudioRequest::Sample));
        assert_ne!(fresh.connection_epoch, stale.connection_epoch);
        runtime.apply_audio_snapshot(AudioSnapshotResult {
            demand: stale,
            state: AudioState::default(),
        });
        assert_eq!(runtime.pending_audio_refresh, Some(fresh));
    }

    #[test]
    fn service_loss_cancels_retry_and_rejects_stale_result() {
        let mut runtime = ResidentRuntime::isolated();
        runtime.audio_worker_start = Some(Box::new(|| Err("injected".into())));
        runtime.request_audio_refresh();
        runtime.ensure_audio_worker(Duration::ZERO);
        let stale = runtime.pending_audio_refresh.expect("pending demand");
        runtime.lose_audio_connection();
        assert!(runtime.pending_audio_refresh.is_none());
        runtime.apply_audio_snapshot(AudioSnapshotResult {
            demand: stale,
            state: AudioState {
                sink: audio::Endpoint {
                    volume: 50,
                    available: true,
                    ..audio::Endpoint::default()
                },
                source: audio::Endpoint::default(),
            },
        });
        assert_eq!(runtime.audio_worker_retry.remaining(Duration::ZERO), None);
        assert_eq!(runtime.audio, AudioState::default());
        runtime.request_audio_refresh();
        let fresh = runtime.pending_audio_refresh.expect("fresh demand");
        assert_ne!(fresh.connection_epoch, stale.connection_epoch);
    }

    #[test]
    fn bar_hover_and_workspace_motion_only_dirty_affected_outputs() {
        let mut runtime = ResidentRuntime::isolated();
        runtime.synthetic_proxies = true;
        let mut tokens = [0u8; 3];
        for (idx, (global, name)) in [(1_u32, "DP-1"), (2_u32, "HDMI-A-1"), (3_u32, "DP-2")]
            .into_iter()
            .enumerate()
        {
            runtime.outputs.push(crate::runtime::resident::NamedOutput {
                global,
                proxy: std::ptr::null_mut(),
                name: name.into(),
                scale: 1,
                height: 1080,
            });
            runtime.bars.push(crate::runtime::bar::Bar {
                output_global: global,
                surface: LayerSurface {
                    surface: (&mut tokens[idx] as *mut u8).cast(),
                    width: 1920,
                    height: 42,
                    ..LayerSurface::default()
                },
            });
        }
        let workspaces = r#"[
            {"id":1,"name":"1","monitor":"DP-1","windows":1},
            {"id":2,"name":"2","monitor":"DP-1","windows":0},
            {"id":3,"name":"3","monitor":"HDMI-A-1","windows":1},
            {"id":4,"name":"4","monitor":"DP-2","windows":1}
        ]"#;
        let monitors = r#"[
            {"name":"DP-1","activeWorkspace":{"id":1},"focused":true},
            {"name":"HDMI-A-1","activeWorkspace":{"id":3},"focused":false},
            {"name":"DP-2","activeWorkspace":{"id":4},"focused":false}
        ]"#;
        assert!(
            runtime
                .bars
                .adopt_workspaces(workspaces, monitors, Some("DP-1"), Duration::ZERO)
        );
        runtime.bars.mark_all_dirty();
        let clear_dirty = |rt: &mut ResidentRuntime| {
            for bar in rt.bars.bars_mut() {
                bar.surface.pacing.mark_render_succeeded();
            }
        };
        let dirty_flags = |rt: &ResidentRuntime| -> [bool; 3] {
            [
                rt.bars.bars()[0].surface.pacing.is_dirty(),
                rt.bars.bars()[1].surface.pacing.is_dirty(),
                rt.bars.bars()[2].surface.pacing.is_dirty(),
            ]
        };

        // Find a real interactive control coordinate on DP-1's bar layout (workspace pill 0).
        let dp1_ws = runtime.bars.workspaces_for("DP-1", Duration::ZERO);
        let arranged = runtime.bar_modules(dp1_ws);
        let layout = runtime.bar_layout(1920.0);
        let (hx, hy) = (0..1920)
            .step_by(4)
            .find_map(|x| {
                let xf = x as f32;
                let yf = 21.0;
                layout
                    .hover(xf, yf, arranged.modules())
                    .filter(|zone| match zone {
                        BarZone::Module(id) => id.is_control(),
                        BarZone::WorkspacePill(_) => true,
                    })
                    .map(|_| (xf, yf))
            })
            .expect("bar must have at least one interactive zone");

        // 1. Hover on DP-1 only dirties DP-1.
        clear_dirty(&mut runtime);
        let dp1_surface = runtime.bars.bars()[0].surface.surface;
        let hdmi_surface = runtime.bars.bars()[1].surface.surface;
        runtime.resolve_bar_hover(dp1_surface, hx, hy);
        assert_eq!(dirty_flags(&runtime), [true, false, false]);

        // 2. Moving hover from DP-1 to HDMI-A-1 dirties DP-1 and HDMI-A-1, never DP-2.
        clear_dirty(&mut runtime);
        runtime.resolve_bar_hover(hdmi_surface, hx, hy);
        assert_eq!(dirty_flags(&runtime), [true, true, false]);

        // 3. Clearing hover only dirties HDMI-A-1; pointer capability loss behaves the same.
        clear_dirty(&mut runtime);
        runtime.clear_hover();
        assert_eq!(dirty_flags(&runtime), [false, true, false]);

        clear_dirty(&mut runtime);
        runtime.resolve_bar_hover(dp1_surface, hx, hy);
        clear_dirty(&mut runtime);
        runtime.release_pointer();
        assert_eq!(dirty_flags(&runtime), [true, false, false]);

        // 4. Switching active workspace on DP-1 only dirties DP-1.
        clear_dirty(&mut runtime);
        runtime.handle_compositor_events(&[HyprEvent::FocusedWorkspace {
            output: "DP-1".into(),
            workspace: 2,
        }]);
        assert_eq!(dirty_flags(&runtime), [true, false, false]);

        // 5. While DP-1's pill animation runs, advance_bar_motion only dirties DP-1.
        clear_dirty(&mut runtime);
        runtime.advance_bar_motion();
        assert_eq!(dirty_flags(&runtime), [true, false, false]);
    }

    #[test]
    fn backlight_polling_gates_on_bar_config_and_backs_off_when_absent() {
        // 1. A bar without ModuleId::Backlight must never queue or spawn the backlight worker.
        let mut hidden = ResidentRuntime::isolated();
        hidden.bar_config = crate::features::bar::config::parse("[bar]\nright = [\"date\"]").0;
        let spawned = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let spawned_flag = std::sync::Arc::clone(&spawned);
        hidden.backlight_worker_start = Box::new(move || {
            spawned_flag.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err("should not spawn".into())
        });
        hidden.advance_stats();
        assert_eq!(hidden.backlight_generation, 0);
        assert!(hidden.pending_backlight_refresh.is_none());
        assert_eq!(spawned.load(std::sync::atomic::Ordering::SeqCst), 0);

        // 2. When ModuleId::Backlight IS shown, an absent device (desktop) backs off for 60s,
        // while a present device (laptop) keeps polling on every stats tick.
        let mut runtime = ResidentRuntime::isolated();
        assert!(runtime.bar_config.shows(ModuleId::Backlight));
        runtime.backlight_worker_start = Box::new(|| Err("stubbed in test".into()));
        runtime.advance_stats();
        assert_eq!(runtime.backlight_generation, 1);
        let demand = runtime
            .pending_backlight_refresh
            .take()
            .expect("initial backlight sample queued");
        runtime.apply_backlight_snapshot(
            crate::platform::backlight_worker::BacklightSnapshotResult {
                demand,
                brightness: None,
            },
        );

        // Next stats ticks inside the 60s absent-hardware window must not queue new samples.
        assert!(
            runtime
                .backlight_next_sample_at
                .is_some_and(|due| due >= BACKLIGHT_ABSENT_POLL_INTERVAL)
        );
        runtime.advance_stats();
        assert_eq!(
            runtime.backlight_generation, 1,
            "absent desktop backlight must not repoll every second"
        );
        assert!(runtime.pending_backlight_refresh.is_none());

        // Once the 60s backoff deadline expires, it probes once again.
        runtime.backlight_next_sample_at = Some(Duration::ZERO);
        runtime.advance_stats();
        assert_eq!(runtime.backlight_generation, 2);
        let demand = runtime
            .pending_backlight_refresh
            .take()
            .expect("re-probe queued after 60s");

        // When a laptop backlight IS present, subsequent stats ticks resume normal 1 Hz polling.
        runtime.apply_backlight_snapshot(
            crate::platform::backlight_worker::BacklightSnapshotResult {
                demand,
                brightness: Some(backlight::Brightness { percentage: 75 }),
            },
        );
        assert_eq!(runtime.backlight_next_sample_at, None);
        runtime.advance_stats();
        assert_eq!(runtime.backlight_generation, 3);
        assert!(runtime.pending_backlight_refresh.is_some());
    }
}
