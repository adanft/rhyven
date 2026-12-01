//! One status-bar surface per live output, and the clock that drives their only timed redraw.
//!
//! The bars share the runtime's poll cycle, renderer, and layer shell. This module owns which
//! outputs have a bar and what the clock currently reads; the runtime owns the Wayland calls.

#[cfg(test)]
use crate::features::bar::layout::standard_margin;
use crate::features::bar::layout::{BarZone, Edges, bar_height};
use crate::features::bar::model::Workspace;
use crate::platform::hyprland_ipc::{parse_active_workspaces, parse_workspaces};
use crate::platform::local_time::{local_time, seconds_to_next_minute};
use crate::platform::wayland::*;
use crate::runtime::layer_surface::LayerSurface;
use crate::runtime::surface_scale::SurfaceScale;
use crate::shared::ui::Motion;
use crate::shared::ui::motion;
use std::collections::HashMap;
use std::time::Duration;

/// Anchoring to three edges makes the compositor stretch the surface across the output, so the
/// bar never has to learn the output's width to fill it.
pub(crate) const BAR_ANCHOR: u32 = 1 | 4 | 8;
/// Zero width means "as wide as the anchors imply".
///
/// The height answers to the file now: a margin somebody widened is room the bar actually takes.
/// A ground is not, because the bar's plate is the row it holds rather than a frame around it.
pub(crate) fn bar_size(margin: Edges, padding: Edges) -> (u32, u32) {
    (0, bar_height(margin, padding))
}

/// Reserving the bar's own height keeps maximized windows from sitting underneath it.
///
/// The whole height, margins included. A floating bar's margin is not spare room for a window to
/// reach into — it is the wallpaper the bar is floating on, and a window sitting in it would be
/// under the bar rather than beside it.
pub(crate) fn bar_exclusive_zone(margin: Edges, padding: Edges) -> i32 {
    bar_height(margin, padding) as i32
}

/// One bar, bound to the output it belongs to.
pub(crate) struct Bar {
    pub output_global: u32,
    pub surface: LayerSurface,
}

/// Every bar, the clock they all display, and which control the pointer sits over.
///
/// Hover names at most one bar's output, since only one output has the pointer at a time.
#[derive(Default)]
pub(crate) struct Bars {
    bars: Vec<Bar>,
    clock: String,
    /// The calendar date, refreshed by the same minute tick as the clock. Kept beside it rather
    /// than on its own midnight timer: a date that only ever changes when the clock also changes
    /// has nothing to gain from a second wakeup source, and one source cannot drift from itself.
    date: String,
    workspaces: Vec<Workspace>,
    /// Ids marked urgent by a resolved `urgent>>ADDRESS` event. Kept out of `workspaces` itself
    /// — the two replies that rebuild that `Vec` on every refresh carry no urgency field, so
    /// storing it there would mean silently losing it on the next unrelated refresh (a rename, a
    /// focus change, a clock-driven poll) unless carried forward by hand. `workspaces_for` joins
    /// the two back together for a renderer.
    urgent_workspaces: std::collections::HashSet<i32>,
    hover: Option<(u32, BarZone)>,
    /// The pill that is growing, the one giving the width up, and how far through they are.
    ///
    /// One movement at a time. Focus is one thing: two pills change and no third does, so a
    /// movement per workspace would be a list whose entries are all finished except two.
    focus_motion: FocusMotion,
    /// Output names whose displayed workspace state changed since the last selective dirty pass.
    dirty_workspace_outputs: std::collections::HashSet<String>,
}

/// The width changes the bars are part-way through, one output at a time.
#[derive(Debug, Clone, Default)]
struct FocusMotion {
    /// One movement per output.
    ///
    /// A pill is wide because its workspace is the active one on its own monitor, not because
    /// anyone is currently looking at that monitor. Focus crossing from one screen to another
    /// changes the active workspace on neither of them, so it must start no movement on either
    /// — a bar that shrank its pill when you looked away would be reporting that you had closed
    /// the workspace you left open there.
    outputs: HashMap<String, OutputFocus>,
}

/// What one output's active workspace last did.
#[derive(Debug, Clone, Copy, Default)]
struct OutputFocus {
    /// The workspace taking the width on this output.
    entering: Option<i32>,
    /// The one giving it up.
    leaving: Option<i32>,
    motion: Option<Motion>,
}

impl FocusMotion {
    /// Notes which workspace is active on each output, and reports every output whose pill began
    /// moving for it.
    fn focus(&mut self, next: &[Workspace], now: Duration) -> Vec<String> {
        let mut moved = Vec::new();
        for workspace in next {
            let active = next
                .iter()
                .find(|other| other.output == workspace.output && other.focused)
                .map(|other| other.id);
            if self.settle(&workspace.output, active, now)
                && !moved.iter().any(|output| output == &workspace.output)
            {
                moved.push(workspace.output.clone());
            }
        }
        // A monitor that went away takes its movement with it, so one plugged back in later
        // starts from rest rather than resuming a movement nobody saw.
        self.outputs
            .retain(|output, _| next.iter().any(|workspace| workspace.output == *output));
        moved
    }

    /// Collects every output currently mid-animation, plus any output whose motion just finished
    /// (clearing its completed `Motion` so it receives one final settled frame and stops waking).
    fn take_dirty_outputs(&mut self, now: Duration) -> Vec<String> {
        let mut dirty = Vec::new();
        for (output, entry) in &mut self.outputs {
            let Some(motion) = entry.motion else {
                continue;
            };
            if motion.remaining(now).is_some() {
                dirty.push(output.clone());
            } else {
                entry.motion = None;
                dirty.push(output.clone());
            }
        }
        dirty
    }

    /// Moves one output's pill, and reports whether that is worth a redraw.
    ///
    /// A move that arrives while the last one is still running replaces it rather than queueing
    /// behind it: the user has already moved on, and a pill still catching up to a workspace
    /// they left is a bar reporting the past. What it replaces snaps to where it was going,
    /// which is the same place it would have reached.
    fn settle(&mut self, output: &str, active: Option<i32>, now: Duration) -> bool {
        let entry = self.outputs.entry(output.to_owned()).or_default();
        if entry.entering == active {
            return false;
        }
        // The first time an output's active workspace is learned there is nowhere to move from.
        // That is a bar being drawn for the first time, or a monitor that just appeared, and a
        // pill grown out of nothing there would be motion reporting a change that did not
        // happen.
        let known = entry.entering.is_some() || entry.motion.is_some();
        entry.leaving = entry.entering;
        entry.entering = active;
        entry.motion = known.then(|| Motion::starting(now, motion::SHORT));
        known
    }

    /// How much of the extra width one workspace has right now.
    fn growth(&self, workspace: &Workspace, now: Duration) -> f32 {
        // Where it belongs when nothing is moving it: wide if it is the active workspace on its
        // own output, and that is a fact about the monitor rather than about where focus is.
        let resting = f32::from(u8::from(workspace.focused));
        let Some(motion) = self
            .outputs
            .get(&workspace.output)
            .and_then(|entry| entry.motion)
        else {
            // Nothing has moved on this output since the bar started. A bar that animated its
            // first paint would grow a pill out of nothing on every login.
            return resting;
        };
        let entry = &self.outputs[&workspace.output];
        let id = Some(workspace.id);
        if id == entry.entering {
            motion.at(now)
        } else if id == entry.leaving {
            1.0 - motion.at(now)
        } else {
            // Untouched by this move, so it is wherever it belongs. A pill that is somehow both
            // focused and not the one entering is one the compositor moved without telling us,
            // and the honest answer there is its resting width.
            resting
        }
    }

    /// How long until there is nothing left to draw, or nothing when there already is not.
    fn remaining(&self, now: Duration) -> Option<Duration> {
        self.outputs
            .values()
            .filter_map(|entry| entry.motion?.remaining(now))
            .max()
    }
}

/// Result of applying an event against the cached workspace topology.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FocusAdoption {
    Unchanged,
    Changed,
    NeedsReconciliation,
}

impl Bars {
    pub(crate) fn clock(&self) -> &str {
        &self.clock
    }

    pub(crate) fn date(&self) -> &str {
        &self.date
    }

    pub(crate) fn bars(&self) -> &[Bar] {
        &self.bars
    }

    pub(crate) fn bars_mut(&mut self) -> &mut [Bar] {
        &mut self.bars
    }

    pub(crate) fn push(&mut self, bar: Bar) {
        self.bars.push(bar);
    }

    pub(crate) fn has_output(&self, output_global: u32) -> bool {
        self.bars
            .iter()
            .any(|bar| bar.output_global == output_global)
    }

    /// Applies one output's integer scale to its existing bar and describes the Wayland request
    /// needed to commit the change. An unchanged scale produces no request and no redraw.
    pub(crate) fn update_output_scale(
        &mut self,
        output_global: u32,
        scale: i32,
    ) -> Option<(*mut wl_surface, i32)> {
        let bar = self
            .bars
            .iter_mut()
            .find(|bar| bar.output_global == output_global)?;
        let scale = SurfaceScale::Integer(scale.max(1));
        if bar.surface.scale == scale {
            return None;
        }
        bar.surface.scale = scale;
        bar.surface.pacing.mark_dirty();
        Some((bar.surface.surface, scale.buffer_scale()))
    }

    /// Returns the bar owning a layer proxy, so one listener can serve every surface.
    pub(crate) fn find_layer(&mut self, layer: *mut zwlr_layer_surface_v1) -> Option<&mut Bar> {
        self.bars
            .iter_mut()
            .find(|bar| bar.surface.owns_layer(layer))
    }

    pub(crate) fn retire_frame(&mut self, callback: *mut wl_callback) -> bool {
        self.bars
            .iter_mut()
            .any(|bar| bar.surface.retire_frame(callback))
    }

    pub(crate) fn find_surface(&self, surface: *mut wl_surface) -> Option<usize> {
        self.bars
            .iter()
            .position(|bar| !surface.is_null() && bar.surface.surface == surface)
    }

    /// Removes the bar for an output, handing its surface back so the caller can destroy it.
    pub(crate) fn take_output(&mut self, output_global: u32) -> Option<LayerSurface> {
        let index = self
            .bars
            .iter()
            .position(|bar| bar.output_global == output_global)?;
        if self
            .hover
            .is_some_and(|(hovered, _)| hovered == output_global)
        {
            self.hover = None;
        }
        Some(self.bars.remove(index).surface)
    }

    pub(crate) fn take_all(&mut self) -> Vec<LayerSurface> {
        std::mem::take(&mut self.bars)
            .into_iter()
            .map(|bar| bar.surface)
            .collect()
    }

    /// Updates the displayed time and date from one conversion. Returns whether either string
    /// actually changed, so a wake that lands on the same minute costs nothing.
    pub(crate) fn tick_clock(&mut self, unix_seconds: u64) -> bool {
        let resolved = local_time(unix_seconds);
        let clock = resolved.map_or_else(String::new, |time| time.to_hhmm());
        let date = resolved.map_or_else(String::new, |time| time.to_month_day());
        if clock == self.clock && date == self.date {
            return false;
        }
        self.clock = clock;
        self.date = date;
        true
    }

    /// How long until the clock's next redraw is due.
    pub(crate) fn next_clock_wait(unix_seconds: u64) -> Duration {
        Duration::from_secs(seconds_to_next_minute(unix_seconds))
    }

    /// The workspaces of one output, in ascending id order.
    pub(crate) fn workspaces_for(&self, output: &str, now: Duration) -> Vec<Workspace> {
        let mut owned: Vec<_> = self
            .workspaces
            .iter()
            .filter(|workspace| workspace.output == output)
            .cloned()
            .map(|workspace| Workspace {
                urgent: self.urgent_workspaces.contains(&workspace.id),
                growth: self.focus_motion.growth(&workspace, now),
                ..workspace
            })
            .collect();
        owned.sort_by_key(|workspace| workspace.id);
        owned
    }

    /// Replaces workspace state from a pair of replies. Focus comes from the monitors reply
    /// because that is the only place the compositor states it per output.
    ///
    /// Neither reply carries urgency, so every freshly-built `Workspace` starts `urgent: false`
    /// here — `workspaces_for` is what joins the real value in. What this call does own is
    /// clearing urgency for whatever just became focused: a workspace you're looking at is never
    /// also urgent, and this is the one place both of Hyprland's ways of telling us that (a
    /// monitor's active workspace changing, or the workspace itself activating) already funnel
    /// through, since both trigger a `StateChanged` event and this reply is read on every one.
    pub(crate) fn adopt_workspaces(
        &mut self,
        workspaces: &str,
        monitors: &str,
        focused_output: Option<&str>,
        now: Duration,
    ) -> bool {
        let active = parse_active_workspaces(monitors);
        let next: Vec<_> = parse_workspaces(workspaces)
            .into_iter()
            .map(|(id, _name, output, windows)| Workspace {
                focused: active
                    .iter()
                    .any(|(monitor, active_id)| *monitor == output && *active_id == id),
                output_focused: focused_output == Some(output.as_str()),
                // At rest. The animated value is joined in by `workspaces_for`, which is the
                // only place that knows when focus last moved.
                growth: 0.0,
                id,
                output,
                windows,
                urgent: false,
            })
            .collect();

        let mut cleared_urgent = Vec::new();
        for workspace in next.iter().filter(|workspace| workspace.focused) {
            if self.urgent_workspaces.remove(&workspace.id) {
                cleared_urgent.push(workspace.id);
            }
        }
        // Every output moves its own pill, and only when the active workspace on that output
        // actually changed. Focus crossing between monitors changes neither one's.
        let moved_outputs = self.focus_motion.focus(&next, now);
        let moved = !moved_outputs.is_empty();

        if next == self.workspaces && cleared_urgent.is_empty() && !moved {
            return false;
        }
        self.record_changed_workspace_outputs(&next, &cleared_urgent, &moved_outputs);
        self.workspaces = next;
        true
    }

    /// Applies a focus event without rebuilding workspace topology.
    pub(crate) fn adopt_focus_event(
        &mut self,
        output: &str,
        workspace_id: i32,
        focused_output: Option<&str>,
        now: Duration,
    ) -> FocusAdoption {
        if !self
            .workspaces
            .iter()
            .any(|workspace| workspace.output == output && workspace.id == workspace_id)
        {
            return FocusAdoption::NeedsReconciliation;
        }
        let mut next = self.workspaces.clone();
        let mut changed = false;
        for workspace in &mut next {
            if workspace.output == output {
                let focused = workspace.id == workspace_id;
                changed |= workspace.focused != focused;
                workspace.focused = focused;
            }
            let output_focused = focused_output == Some(workspace.output.as_str());
            changed |= workspace.output_focused != output_focused;
            workspace.output_focused = output_focused;
        }
        if !changed {
            return FocusAdoption::Unchanged;
        }
        let mut cleared_urgent = Vec::new();
        for workspace in next.iter().filter(|workspace| workspace.focused) {
            if self.urgent_workspaces.remove(&workspace.id) {
                cleared_urgent.push(workspace.id);
            }
        }
        let moved_outputs = self.focus_motion.focus(&next, now);
        self.record_changed_workspace_outputs(&next, &cleared_urgent, &moved_outputs);
        self.workspaces = next;
        FocusAdoption::Changed
    }

    /// Refreshes per-output focus while retaining the cached workspace topology.
    pub(crate) fn adopt_monitor_focus(
        &mut self,
        monitors: &str,
        focused_output: Option<&str>,
        now: Duration,
    ) -> FocusAdoption {
        let active = parse_active_workspaces(monitors);
        if self.workspaces.is_empty() {
            return FocusAdoption::NeedsReconciliation;
        }
        let all_outputs_resolved = self.workspaces.iter().all(|workspace| {
            active.iter().any(|(output, id)| {
                output == &workspace.output
                    && self
                        .workspaces
                        .iter()
                        .any(|candidate| candidate.output == *output && candidate.id == *id)
            })
        });
        if !all_outputs_resolved {
            return FocusAdoption::NeedsReconciliation;
        }
        let mut next = self.workspaces.clone();
        for workspace in &mut next {
            workspace.focused = active
                .iter()
                .any(|(output, id)| output == &workspace.output && *id == workspace.id);
            workspace.output_focused = focused_output == Some(workspace.output.as_str());
        }
        if next == self.workspaces {
            return FocusAdoption::Unchanged;
        }
        let mut cleared_urgent = Vec::new();
        for workspace in next.iter().filter(|workspace| workspace.focused) {
            if self.urgent_workspaces.remove(&workspace.id) {
                cleared_urgent.push(workspace.id);
            }
        }
        let moved_outputs = self.focus_motion.focus(&next, now);
        self.record_changed_workspace_outputs(&next, &cleared_urgent, &moved_outputs);
        self.workspaces = next;
        FocusAdoption::Changed
    }

    fn record_changed_workspace_outputs(
        &mut self,
        next: &[Workspace],
        cleared_urgent: &[i32],
        moved_outputs: &[String],
    ) {
        let mut outputs = std::collections::HashSet::new();
        for workspace in self.workspaces.iter().chain(next.iter()) {
            outputs.insert(workspace.output.as_str());
        }
        for output in outputs {
            let mut before_for: Vec<&Workspace> = self
                .workspaces
                .iter()
                .filter(|workspace| workspace.output == output)
                .collect();
            let mut after_for: Vec<&Workspace> = next
                .iter()
                .filter(|workspace| workspace.output == output)
                .collect();
            before_for.sort_by_key(|workspace| workspace.id);
            after_for.sort_by_key(|workspace| workspace.id);
            if before_for != after_for {
                self.dirty_workspace_outputs.insert(output.to_owned());
            }
        }
        for workspace_id in cleared_urgent {
            if let Some(workspace) = next
                .iter()
                .chain(self.workspaces.iter())
                .find(|workspace| workspace.id == *workspace_id)
            {
                self.dirty_workspace_outputs
                    .insert(workspace.output.clone());
            }
        }
        for output in moved_outputs {
            self.dirty_workspace_outputs.insert(output.clone());
        }
    }

    /// How long until the pills have stopped moving, or nothing when they already have.
    ///
    /// What the runtime bounds its next wait by. A movement nobody wakes up for finishes on
    /// whatever unrelated event happens next — a jump with a delay in front of it.
    pub(crate) fn frame_recovery_remaining(&self, now: Duration) -> Option<Duration> {
        self.bars
            .iter()
            .filter_map(|bar| {
                crate::runtime::layer_surface::frame_recovery_deadline(
                    bar.surface.pacing.is_dirty(),
                    bar.surface.frame_submitted_at,
                    now,
                )
            })
            .min()
    }

    pub(crate) fn motion_remaining(&self, now: Duration) -> Option<Duration> {
        self.focus_motion.remaining(now)
    }

    /// Marks the workspaces resolved from `urgent>>ADDRESS` events. Strictly additive: a
    /// resolution only ever adds marks, because the snapshot behind it says where the urgent
    /// clients are, not that everything else stopped being urgent — un-marking belongs solely to
    /// the focus paths and to `clear_workspaces`. Refuses a workspace already focused, so a
    /// resolution can never fight the invariant that a workspace you're looking at is never also
    /// urgent. Returns whether anything actually changed, so the caller knows whether to redraw.
    pub(crate) fn resolve_urgent(&mut self, workspaces: &[i32]) -> bool {
        let mut changed = false;
        for workspace_id in workspaces {
            if self
                .workspaces
                .iter()
                .any(|workspace| workspace.id == *workspace_id && workspace.focused)
            {
                continue;
            }
            if self.urgent_workspaces.insert(*workspace_id) {
                changed = true;
                if let Some(workspace) = self
                    .workspaces
                    .iter()
                    .find(|workspace| workspace.id == *workspace_id)
                {
                    self.dirty_workspace_outputs
                        .insert(workspace.output.clone());
                }
            }
        }
        changed
    }

    #[cfg(test)]
    pub(crate) fn mark_urgent(&mut self, workspace_id: i32) -> bool {
        if self
            .workspaces
            .iter()
            .any(|workspace| workspace.id == workspace_id && workspace.focused)
        {
            return false;
        }
        let inserted = self.urgent_workspaces.insert(workspace_id);
        if inserted
            && let Some(workspace) = self
                .workspaces
                .iter()
                .find(|workspace| workspace.id == workspace_id)
        {
            self.dirty_workspace_outputs
                .insert(workspace.output.clone());
        }
        inserted
    }

    /// Forgets compositor-sourced state without touching the clock or the surfaces. Urgency goes
    /// with it: an address resolved before a compositor restart means nothing after one.
    pub(crate) fn clear_workspaces(&mut self) -> bool {
        let had = !self.workspaces.is_empty() || !self.urgent_workspaces.is_empty();
        self.workspaces.clear();
        self.urgent_workspaces.clear();
        self.dirty_workspace_outputs.clear();
        had
    }

    /// Workspace updates may spend the surface's single recovery allowance early. Repeated
    /// updates still coalesce behind the same callback instead of cancelling compositor pacing.
    pub(crate) fn mark_workspaces_dirty(&mut self) {
        self.dirty_workspace_outputs.clear();
        for bar in &mut self.bars {
            bar.surface.grant_frame_recovery();
            bar.surface.pacing.mark_dirty();
        }
    }

    /// Marks only bars whose output's workspace state changed since the last selective dirty pass.
    pub(crate) fn mark_pending_workspace_outputs_dirty<'a>(
        &mut self,
        output_name: impl Fn(u32) -> &'a str,
        grant_recovery: bool,
    ) {
        if self.dirty_workspace_outputs.is_empty() {
            return;
        }
        let dirty_outputs = std::mem::take(&mut self.dirty_workspace_outputs);
        for bar in &mut self.bars {
            let name = output_name(bar.output_global);
            if !name.is_empty() && dirty_outputs.contains(name) {
                if grant_recovery {
                    bar.surface.grant_frame_recovery();
                }
                bar.surface.pacing.mark_dirty();
            }
        }
    }

    /// Marks only bars whose output currently has active (or just-finished) workspace pill motion.
    pub(crate) fn mark_moving_outputs_dirty<'a>(
        &mut self,
        now: Duration,
        output_name: impl Fn(u32) -> &'a str,
    ) {
        let moving = self.focus_motion.take_dirty_outputs(now);
        if moving.is_empty() {
            return;
        }
        for bar in &mut self.bars {
            let name = output_name(bar.output_global);
            if !name.is_empty() && moving.iter().any(|output| output == name) {
                bar.surface.pacing.mark_dirty();
            }
        }
    }

    pub(crate) fn mark_output_dirty(&mut self, output_global: u32) {
        if let Some(bar) = self
            .bars
            .iter_mut()
            .find(|bar| bar.output_global == output_global)
        {
            bar.surface.pacing.mark_dirty();
        }
    }

    pub(crate) fn mark_hover_change_dirty(&mut self, previous: Option<u32>, current: Option<u32>) {
        if let Some(output) = previous {
            self.mark_output_dirty(output);
        }
        if let Some(output) = current
            && Some(output) != previous
        {
            self.mark_output_dirty(output);
        }
    }

    pub(crate) fn mark_all_dirty(&mut self) {
        self.dirty_workspace_outputs.clear();
        for bar in &mut self.bars {
            bar.surface.pacing.mark_dirty();
        }
    }

    /// Updates which control is hovered. Returns whether it changed, so a motion event that
    /// lands on the same control costs nothing.
    pub(crate) fn set_hover(&mut self, hover: Option<(u32, BarZone)>) -> bool {
        if hover == self.hover {
            return false;
        }
        self.hover = hover;
        true
    }

    pub(crate) fn hovered_output(&self) -> Option<u32> {
        self.hover.map(|(output, _)| output)
    }

    /// The hovered zone of one bar's own output, or none — what that bar's own render pass asks
    /// for, having no reason to know about any other output's hover.
    pub(crate) fn hover_for(&self, output_global: u32) -> Option<BarZone> {
        self.hover
            .and_then(|(hovered, zone)| (hovered == output_global).then_some(zone))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::bar::model::ModuleId;

    #[test]
    fn the_bar_stretches_across_its_output_and_reserves_its_height() {
        // Three anchored edges plus a zero width is how a layer surface is told to span the
        // output without the client ever measuring it.
        assert_eq!(BAR_ANCHOR, 13);
        let standard = standard_margin(false);
        assert_eq!(
            bar_size(standard, Edges::ZERO),
            (0, bar_height(standard, Edges::ZERO))
        );
        assert_eq!(
            bar_exclusive_zone(standard, Edges::ZERO),
            bar_height(standard, Edges::ZERO) as i32
        );

        // A ground moves neither: it is painted under the row rather than around it.
        assert_eq!(
            bar_exclusive_zone(standard_margin(true), Edges::ZERO),
            bar_exclusive_zone(standard, Edges::ZERO),
            "turning a ground on does not take room from the windows below"
        );

        // A wider margin does, and this is held against one — the standard bar's height is the
        // number these used to be written as, so a zone ignoring its argument entirely would
        // still match there and hand a bar's own margin back to the windows.
        let held_in = Edges {
            top: standard.top + 10.0,
            ..standard
        };
        assert_ne!(
            bar_exclusive_zone(held_in, Edges::ZERO),
            bar_exclusive_zone(standard, Edges::ZERO)
        );
        assert_eq!(
            bar_exclusive_zone(held_in, Edges::ZERO),
            bar_height(held_in, Edges::ZERO) as i32
        );
        assert_eq!(
            bar_size(held_in, Edges::ZERO),
            (0, bar_height(held_in, Edges::ZERO))
        );
    }

    #[test]
    fn the_clock_only_reports_a_change_when_the_minute_changes() {
        let mut bars = Bars::default();

        assert!(bars.tick_clock(1_700_000_000));
        let shown = bars.clock().to_owned();
        assert_eq!(shown.len(), 5);

        // A wake landing inside the same minute must not dirty every bar.
        assert!(!bars.tick_clock(1_700_000_000));
        assert!(!bars.tick_clock(1_700_000_000 + 30));
        assert!(bars.tick_clock(1_700_000_000 + 60));
        assert_ne!(bars.clock(), shown);
    }

    #[test]
    fn the_clock_wait_lands_on_the_boundary() {
        assert_eq!(Bars::next_clock_wait(0), Duration::from_secs(60));
        // Never zero, never past a minute, and always landing exactly on a boundary.
        for seconds in [0_u64, 1, 59, 60, 1_700_000_000, 1_700_000_030] {
            let wait = Bars::next_clock_wait(seconds).as_secs();
            assert!((1..=60).contains(&wait));
            assert_eq!((seconds + wait) % 60, 0);
        }
    }

    #[test]
    fn bars_are_addressed_by_the_output_they_belong_to() {
        let mut bars = Bars::default();
        bars.push(Bar {
            output_global: 7,
            surface: LayerSurface::default(),
        });
        bars.push(Bar {
            output_global: 9,
            surface: LayerSurface::default(),
        });

        assert!(bars.has_output(7));
        assert!(!bars.has_output(8));
        assert!(bars.take_output(7).is_some());
        assert!(!bars.has_output(7));
        // Removing one output leaves the other bar untouched.
        assert!(bars.has_output(9));
        assert_eq!(bars.take_all().len(), 1);
        assert!(bars.bars().is_empty());
    }

    #[test]
    fn existing_bar_adopts_a_changed_output_scale() {
        let mut bars = Bars::default();
        let surface = std::ptr::NonNull::<wl_surface>::dangling().as_ptr();
        bars.push(Bar {
            output_global: 7,
            surface: LayerSurface {
                surface,
                width: 640,
                height: bar_height(standard_margin(false), Edges::ZERO) as i32,
                ..LayerSurface::default()
            },
        });

        assert_eq!(bars.update_output_scale(7, 2), Some((surface, 2)));

        let bar = &bars.bars()[0].surface;
        assert_eq!(bar.scale, SurfaceScale::Integer(2));
        assert_eq!(
            bar.physical_size(),
            Some((
                1280,
                bar_height(standard_margin(false), Edges::ZERO) as i32 * 2
            ))
        );
        assert!(bar.pacing.is_dirty());
    }

    #[test]
    fn unchanged_bar_scale_emits_no_update() {
        let mut bars = Bars::default();
        bars.push(Bar {
            output_global: 7,
            surface: LayerSurface {
                scale: SurfaceScale::Integer(2),
                ..LayerSurface::default()
            },
        });

        assert_eq!(bars.update_output_scale(7, 2), None);
        assert!(!bars.bars()[0].surface.pacing.is_dirty());
    }

    #[test]
    fn replacement_bar_does_not_inherit_removed_outputs_scale() {
        let mut bars = Bars::default();
        bars.push(Bar {
            output_global: 7,
            surface: LayerSurface {
                scale: SurfaceScale::Integer(2),
                ..LayerSurface::default()
            },
        });
        let removed = bars.take_output(7).expect("old output has a bar");
        bars.push(Bar {
            output_global: 7,
            surface: LayerSurface {
                scale: SurfaceScale::Integer(1),
                ..LayerSurface::default()
            },
        });

        assert_eq!(removed.scale, SurfaceScale::Integer(2));
        assert!(bars.update_output_scale(7, 2).is_some());
        assert_eq!(bars.bars()[0].surface.scale, SurfaceScale::Integer(2));
        assert_eq!(bars.bars().len(), 1);
    }

    const WORKSPACES: &str = r#"[{"id": 1, "name": "1", "monitor": "DP-1"},
        {"id": 5, "name": "5", "monitor": "HDMI-A-1"},
        {"id": 2, "name": "two", "monitor": "DP-1"}]"#;
    const MONITORS: &str = r#"[{"name": "DP-1", "activeWorkspace": {"id": 2}},
        {"name": "HDMI-A-1", "activeWorkspace": {"id": 5}}]"#;

    #[test]
    fn workspace_rename_does_not_change_visual_state() {
        use crate::features::bar::layout::{BarColors, BarLayout, BarModules};
        use crate::features::bar::model::ModuleContent;
        use crate::theme::Theme;

        let mut bars = Bars::default();
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), Duration::ZERO);
        let before = bars.workspaces_for("DP-1", Duration::ZERO);
        let renamed = WORKSPACES.replace("\"two\"", "\"web\"");

        assert!(!bars.adopt_workspaces(&renamed, MONITORS, Some("DP-1"), Duration::ZERO));
        assert_eq!(bars.workspaces_for("DP-1", Duration::ZERO), before);
        let held = [ModuleContent::workspaces(
            bars.workspaces_for("DP-1", Duration::ZERO),
        )];
        let modules = BarModules {
            left: &held,
            ..Default::default()
        };
        let mut labels = Vec::new();
        let scene = BarLayout::new(1920.0).scene(
            modules,
            None,
            1.0,
            &mut labels,
            BarColors::resolve(&Theme::DEFAULT.palette, false),
        );
        assert_eq!(
            scene
                .text
                .iter()
                .map(|text| text.content)
                .collect::<Vec<_>>(),
            ["1", "2"]
        );
    }

    #[test]
    fn workspace_adoption_preserves_validation_and_visible_changes() {
        for invalid in [
            r#"[{"id":1,"monitor":"DP-1"}]"#,
            r#"[{"id":0,"name":"web","monitor":"DP-1"}]"#,
            r#"[{"id":-1,"name":"special","monitor":"DP-1"}]"#,
        ] {
            let mut bars = Bars::default();
            assert!(!bars.adopt_workspaces(invalid, MONITORS, Some("DP-1"), Duration::ZERO));
        }
        for (snapshot, monitors, focused) in [
            (
                WORKSPACES.replace("\"id\": 1", "\"id\": 3"),
                MONITORS,
                Some("DP-1"),
            ),
            (
                WORKSPACES.replacen("DP-1", "HDMI-A-1", 1),
                MONITORS,
                Some("DP-1"),
            ),
            (
                WORKSPACES.replace("\"id\": 1", "\"windows\": 2, \"id\": 1"),
                MONITORS,
                Some("DP-1"),
            ),
            (
                WORKSPACES.into(),
                r#"[{"name":"DP-1","activeWorkspace":{"id":1}}]"#,
                Some("DP-1"),
            ),
            (WORKSPACES.into(), MONITORS, Some("HDMI-A-1")),
        ] {
            let mut bars = Bars::default();
            bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), Duration::ZERO);
            assert!(bars.adopt_workspaces(&snapshot, monitors, focused, Duration::ZERO));
        }
    }

    #[test]
    fn each_bar_gets_its_own_output_in_id_order() {
        let mut bars = Bars::default();

        assert!(bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), Duration::ZERO));

        let first = bars.workspaces_for("DP-1", Duration::ZERO);
        assert_eq!(
            first
                .iter()
                .map(|workspace| workspace.id)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
        // Exactly one workspace is focused per output, and it is the one the monitor reports.
        assert_eq!(
            first.iter().filter(|workspace| workspace.focused).count(),
            1
        );
        assert!(first[1].focused);
        assert!(first.iter().all(|workspace| workspace.output_focused));
        let second = bars.workspaces_for("HDMI-A-1", Duration::ZERO);
        assert_eq!(second.len(), 1);
        assert!(second[0].focused);
        assert!(!second[0].output_focused);
        assert!(bars.workspaces_for("absent", Duration::ZERO).is_empty());
    }

    #[test]
    fn focus_event_changes_only_the_named_output_and_clears_urgency() {
        let mut bars = Bars::default();
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), Duration::ZERO);
        bars.mark_urgent(1);

        assert_eq!(
            bars.adopt_focus_event("DP-1", 1, Some("HDMI-A-1"), Duration::ZERO),
            FocusAdoption::Changed
        );
        assert!(bars.workspaces_for("DP-1", Duration::ZERO)[0].focused);
        assert!(bars.workspaces_for("HDMI-A-1", Duration::ZERO)[0].focused);
        assert!(!bars.workspaces_for("DP-1", Duration::ZERO)[0].urgent);
        assert!(!bars.workspaces_for("DP-1", Duration::ZERO)[0].output_focused);
        assert!(bars.workspaces_for("HDMI-A-1", Duration::ZERO)[0].output_focused);
    }

    #[test]
    fn duplicate_and_unknown_focus_events_are_explicit_without_corrupting_state() {
        let mut bars = Bars::default();
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), Duration::ZERO);
        assert_eq!(
            bars.adopt_focus_event("DP-1", 2, Some("DP-1"), Duration::ZERO),
            FocusAdoption::Unchanged
        );
        assert_eq!(
            bars.adopt_focus_event("DP-1", 99, Some("DP-1"), Duration::ZERO),
            FocusAdoption::NeedsReconciliation
        );
        assert!(bars.workspaces_for("DP-1", Duration::ZERO)[1].focused);
        assert!(bars.workspaces_for("HDMI-A-1", Duration::ZERO)[0].focused);
    }

    #[test]
    fn focus_changes_move_accent_eligibility_between_outputs() {
        let mut bars = Bars::default();
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), Duration::ZERO);

        assert!(bars.workspaces_for("DP-1", Duration::ZERO)[1].output_focused);
        assert!(!bars.workspaces_for("HDMI-A-1", Duration::ZERO)[0].output_focused);

        assert!(bars.adopt_workspaces(WORKSPACES, MONITORS, Some("HDMI-A-1"), Duration::ZERO));
        assert!(!bars.workspaces_for("DP-1", Duration::ZERO)[1].output_focused);
        assert!(bars.workspaces_for("HDMI-A-1", Duration::ZERO)[0].output_focused);
    }

    #[test]
    fn missing_or_unknown_focus_leaves_every_output_unaccented() {
        let mut bars = Bars::default();
        assert!(bars.adopt_workspaces(WORKSPACES, MONITORS, None, Duration::ZERO));
        assert!(
            bars.workspaces
                .iter()
                .all(|workspace| !workspace.output_focused)
        );

        assert!(!bars.adopt_workspaces(WORKSPACES, MONITORS, Some("unknown"), Duration::ZERO));
        assert!(
            bars.workspaces
                .iter()
                .all(|workspace| !workspace.output_focused)
        );
    }

    #[test]
    fn transient_monitor_snapshot_without_matching_workspace_preserves_state() {
        let mut bars = Bars::default();
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), Duration::ZERO);
        let before = bars.workspaces.clone();

        assert_eq!(
            bars.adopt_monitor_focus(
                r#"[{"name":"DP-1","activeWorkspace":{"id":1}},
                    {"name":"HDMI-A-1","activeWorkspace":{"id":99}}]"#,
                Some("DP-1"),
                Duration::ZERO,
            ),
            FocusAdoption::NeedsReconciliation
        );
        assert_eq!(bars.workspaces, before);
    }

    #[test]
    fn a_named_workspace_snapshot_clears_numeric_focus_without_clearing_unseen_urgency() {
        let mut bars = Bars::default();
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), Duration::ZERO);
        bars.mark_urgent(1);
        let monitors = r#"[{"id":0,"name":"DP-1",
            "activeWorkspace":{"address":"name:dev","type":"named","name":"dev"}},
            {"id":1,"name":"HDMI-A-1","activeWorkspace":{"id":5}}]"#;
        assert!(bars.adopt_workspaces(WORKSPACES, monitors, Some("DP-1"), Duration::ZERO));
        let left = bars.workspaces_for("DP-1", Duration::ZERO);
        assert!(left.iter().all(|workspace| !workspace.focused));
        assert!(
            left.iter()
                .find(|workspace| workspace.id == 1)
                .unwrap()
                .urgent
        );
        assert!(bars.workspaces_for("HDMI-A-1", Duration::ZERO)[0].focused);
    }

    #[test]
    fn unchanged_state_reports_no_change_so_nothing_redraws() {
        let mut bars = Bars::default();
        assert!(bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), Duration::ZERO));

        // Events fire far more often than the state behind them actually differs.
        assert!(!bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), Duration::ZERO));
        assert!(bars.clear_workspaces());
        assert!(!bars.clear_workspaces());
    }

    #[test]
    fn an_urgent_workspace_survives_an_unrelated_refresh() {
        let mut bars = Bars::default();
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), Duration::ZERO);

        // Workspace 1 is not the focused one on DP-1.
        assert!(bars.mark_urgent(1));
        // An unrelated refresh (same reply, nothing actually changed) must not drop it.
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), Duration::ZERO);

        assert!(bars.workspaces_for("DP-1", Duration::ZERO)[0].urgent);
    }

    #[test]
    fn focusing_an_urgent_workspace_clears_it() {
        let mut bars = Bars::default();
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), Duration::ZERO);
        bars.mark_urgent(1);

        const REFOCUSED: &str = r#"[{"name": "DP-1", "activeWorkspace": {"id": 1}},
            {"name": "HDMI-A-1", "activeWorkspace": {"id": 5}}]"#;
        bars.adopt_workspaces(WORKSPACES, REFOCUSED, Some("DP-1"), Duration::ZERO);

        let workspace = &bars.workspaces_for("DP-1", Duration::ZERO)[0];
        assert!(workspace.focused);
        assert!(!workspace.urgent);
    }

    #[test]
    fn the_active_pill_grows_into_its_width_rather_than_jumping_to_it() {
        // The active pill is the widest thing on the bar, and everything to its right sits after
        // it. A width that switched between two values on every workspace change is a bar that
        // flinches, and the eye reads the flinch as the whole island moving.
        let mut bars = Bars::default();
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), Duration::ZERO);
        let start = Duration::from_secs(10);
        // The fixture starts focused on 2; focus moves back to 1 on the same output.
        assert!(bars.adopt_workspaces(
            WORKSPACES,
            r#"[{"name": "DP-1", "activeWorkspace": {"id": 1}},
        {"name": "HDMI-A-1", "activeWorkspace": {"id": 5}}]"#,
            Some("DP-1"),
            start,
        ));

        let growth = |now| {
            bars.workspaces_for("DP-1", now)
                .into_iter()
                .map(|workspace| workspace.growth)
                .collect::<Vec<_>>()
        };

        // At the start the one arriving has none of the width and the one leaving has all of it.
        assert_eq!(growth(start), vec![0.0, 1.0]);
        // Part way, both are somewhere in between and they always add up to one — the island
        // keeps its width, so nothing to the right of it slides.
        let middle = growth(start + motion::SHORT / 2);
        assert!(middle[0] > 0.0 && middle[0] < 1.0);
        assert!((middle[0] + middle[1] - 1.0).abs() < f32::EPSILON);
        // And it stops where it was going.
        assert_eq!(growth(start + motion::SHORT), vec![1.0, 0.0]);
        assert_eq!(growth(start + motion::SHORT * 4), vec![1.0, 0.0]);

        assert_eq!(bars.motion_remaining(start), Some(motion::SHORT));
        assert_eq!(bars.motion_remaining(start + motion::SHORT), None);
    }

    #[test]
    fn a_monitor_losing_focus_keeps_its_own_pill_wide() {
        // A pill is wide because its workspace is the active one on ITS OWN monitor, not because
        // the pointer happens to be over that monitor. Looking away from a screen does not close
        // the workspace you left open on it, and a bar that shrank the pill would be reporting
        // that it did.
        let mut bars = Bars::default();
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), Duration::ZERO);
        let start = Duration::from_secs(10);

        // Nothing changes but which monitor the focus is on. Both monitors keep the workspace
        // they already had.
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("HDMI-A-1"), start);

        let widths = |output, now| {
            bars.workspaces_for(output, now)
                .into_iter()
                .map(|workspace| workspace.growth)
                .collect::<Vec<_>>()
        };

        // Workspace 2 is still the active one on DP-1, so it is still the wide one there — now,
        // part way through anything that might have started, and after.
        assert_eq!(widths("DP-1", start), vec![0.0, 1.0]);
        assert_eq!(widths("DP-1", start + motion::SHORT / 2), vec![0.0, 1.0]);
        assert_eq!(widths("DP-1", start + motion::SHORT), vec![0.0, 1.0]);
        // And the monitor that gained focus has the pill it already had, at full width too.
        assert_eq!(widths("HDMI-A-1", start + motion::SHORT), vec![1.0]);
    }

    #[test]
    fn each_monitor_moves_its_own_pill_and_leaves_the_others_alone() {
        // The other half of the same rule: a workspace change on one screen is that screen's
        // business. One movement shared between every output could only ever be right about one
        // of them at a time.
        let mut bars = Bars::default();
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), Duration::ZERO);
        let start = Duration::from_secs(10);

        // DP-1 switches from 2 to 1. HDMI-A-1 keeps 5 and never had a second workspace to
        // switch to.
        bars.adopt_workspaces(
            WORKSPACES,
            r#"[{"name": "DP-1", "activeWorkspace": {"id": 1}},
        {"name": "HDMI-A-1", "activeWorkspace": {"id": 5}}]"#,
            Some("DP-1"),
            start,
        );

        let widths = |output, now| {
            bars.workspaces_for(output, now)
                .into_iter()
                .map(|workspace| workspace.growth)
                .collect::<Vec<_>>()
        };

        // DP-1 is part way through its own crossing.
        let middle = widths("DP-1", start + motion::SHORT / 2);
        assert!(middle[0] > 0.0 && middle[0] < 1.0, "{middle:?}");
        // And the other screen has not so much as flickered.
        assert_eq!(widths("HDMI-A-1", start), vec![1.0]);
        assert_eq!(widths("HDMI-A-1", start + motion::SHORT / 2), vec![1.0]);
    }

    #[test]
    fn a_monitor_that_is_unplugged_takes_its_movement_with_it() {
        let mut bars = Bars::default();
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), Duration::ZERO);
        let start = Duration::from_secs(10);
        bars.adopt_workspaces(
            WORKSPACES,
            r#"[{"name": "DP-1", "activeWorkspace": {"id": 1}},
        {"name": "HDMI-A-1", "activeWorkspace": {"id": 5}}]"#,
            Some("DP-1"),
            start,
        );
        assert!(bars.motion_remaining(start).is_some());

        // DP-1 goes away mid-movement, and takes the only movement there was with it. Left
        // behind, it would still be holding the loop awake for a screen nobody can see.
        bars.adopt_workspaces(
            r#"[{"id": 5, "name": "5", "monitor": "HDMI-A-1"}]"#,
            r#"[{"name": "HDMI-A-1", "activeWorkspace": {"id": 5}}]"#,
            Some("HDMI-A-1"),
            start,
        );

        assert_eq!(bars.motion_remaining(start), None);
    }

    #[test]
    fn a_bar_that_has_never_seen_focus_move_draws_what_it_always_did() {
        // Nothing animates into existence. A pill grown out of nothing on every login would be
        // motion reporting a change that did not happen.
        let mut bars = Bars::default();
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("HDMI-A-1"), Duration::ZERO);

        for workspace in bars.workspaces_for("DP-1", Duration::ZERO) {
            assert_eq!(workspace.growth, f32::from(u8::from(workspace.focused)));
        }
        assert_eq!(bars.motion_remaining(Duration::ZERO), None);
    }

    #[test]
    fn a_second_move_replaces_the_first_rather_than_queueing_behind_it() {
        // The user has already moved on. A pill still catching up to a workspace they left is a
        // bar reporting the past.
        let mut bars = Bars::default();
        let start = Duration::from_secs(10);
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), start);
        let interrupted = start + motion::SHORT / 3;
        assert!(bars.adopt_workspaces(
            WORKSPACES,
            r#"[{"name": "DP-1", "activeWorkspace": {"id": 1}},
        {"name": "HDMI-A-1", "activeWorkspace": {"id": 5}}]"#,
            Some("DP-1"),
            interrupted,
        ));

        // The clock restarts from the interruption, so the new move gets its whole length.
        assert_eq!(bars.motion_remaining(interrupted), Some(motion::SHORT));
        assert_eq!(
            bars.workspaces_for("DP-1", interrupted + motion::SHORT)
                .into_iter()
                .map(|workspace| workspace.growth)
                .collect::<Vec<_>>(),
            vec![1.0, 0.0]
        );
    }

    #[test]
    fn a_workspace_already_focused_cannot_be_marked_urgent() {
        let mut bars = Bars::default();
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), Duration::ZERO);

        // Workspace 2 is the focused one on DP-1.
        assert!(!bars.mark_urgent(2));
        assert!(!bars.workspaces_for("DP-1", Duration::ZERO)[1].urgent);
        // The resolution path holds the same invariant.
        assert!(!bars.resolve_urgent(&[2]));
        assert!(!bars.workspaces_for("DP-1", Duration::ZERO)[1].urgent);
    }

    #[test]
    fn a_resolution_adds_marks_without_dropping_the_ones_already_held() {
        let mut bars = Bars::default();
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), Duration::ZERO);

        // Workspace 1 became urgent earlier; a later event resolves to workspace 99, one the
        // topology has not caught up with yet. The second resolution says nothing about
        // workspace 1, so it must keep its mark — only focus and stream loss un-mark.
        assert!(bars.resolve_urgent(&[1]));
        assert!(bars.resolve_urgent(&[99]));

        assert!(bars.workspaces_for("DP-1", Duration::ZERO)[0].urgent);
        // Resolving the same workspaces again changes nothing, so nothing redraws for it.
        assert!(!bars.resolve_urgent(&[1, 99]));
    }

    #[test]
    fn losing_the_compositor_stream_forgets_urgency_too() {
        let mut bars = Bars::default();
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), Duration::ZERO);
        bars.mark_urgent(1);

        assert!(bars.clear_workspaces());
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"), Duration::ZERO);

        assert!(!bars.workspaces_for("DP-1", Duration::ZERO)[0].urgent);
    }

    #[test]
    fn marking_an_unresolved_workspace_id_urgent_is_not_rejected() {
        let mut bars = Bars::default();

        // `Bars` has never seen id 99 via `adopt_workspaces` yet — an event can still resolve
        // faster than the next refresh, and there is nothing focused to conflict with.
        assert!(bars.mark_urgent(99));
    }

    #[test]
    fn hover_reports_change_and_answers_only_for_its_own_output() {
        let mut bars = Bars::default();

        assert!(bars.set_hover(Some((7, BarZone::Module(ModuleId::Notifications)))));
        assert_eq!(
            bars.hover_for(7),
            Some(BarZone::Module(ModuleId::Notifications))
        );
        // A different output was never told anything, whoever hovers elsewhere.
        assert_eq!(bars.hover_for(9), None);

        // Landing on the same control again costs nothing.
        assert!(!bars.set_hover(Some((7, BarZone::Module(ModuleId::Notifications)))));
        assert!(bars.set_hover(Some((7, BarZone::WorkspacePill(0)))));
        assert!(bars.set_hover(None));
        assert_eq!(bars.hover_for(7), None);
    }

    #[test]
    fn removing_a_hovered_outputs_bar_clears_its_hover() {
        let mut bars = Bars::default();
        bars.push(Bar {
            output_global: 7,
            surface: LayerSurface::default(),
        });
        bars.set_hover(Some((7, BarZone::Module(ModuleId::Notifications))));

        bars.take_output(7);

        // A later bar reusing this output global must not inherit stale hover from before.
        assert_eq!(bars.hover_for(7), None);
    }

    #[test]
    fn repeated_workspace_updates_cannot_rearm_the_shared_recovery_budget() {
        let mut bars = Bars::default();
        let callback = std::ptr::NonNull::<wl_callback>::dangling().as_ptr();
        let mut surface = LayerSurface {
            frame: callback,
            frame_submitted_at: Some(Duration::ZERO),
            ..LayerSurface::default()
        };
        surface.pacing.mark_frame_submitted();
        bars.push(Bar {
            output_global: 1,
            surface,
        });
        bars.mark_workspaces_dirty();
        assert!(bars.bars[0].surface.pacing.can_render(1, 1));
        bars.bars[0].surface.pacing.mark_frame_submitted();
        for _ in 0..100 {
            bars.mark_workspaces_dirty();
        }
        assert!(!bars.bars[0].surface.pacing.can_render(1, 1));
        assert_eq!(bars.bars[0].surface.frame, callback);
        assert_eq!(bars.frame_recovery_remaining(Duration::from_secs(60)), None);
        assert!(bars.retire_frame(callback));
        assert!(bars.bars[0].surface.pacing.can_render(1, 1));
    }

    #[test]
    fn no_dirty_or_pending_bar_has_no_frame_recovery_deadline() {
        let bars = Bars::default();
        assert_eq!(
            bars.frame_recovery_remaining(Duration::from_millis(1)),
            None
        );
    }

    #[test]
    fn frame_recovery_uses_the_earliest_eligible_bar_deadline() {
        let mut bars = Bars::default();
        let mut first = LayerSurface::default();
        first.pacing.mark_dirty();
        first.frame_submitted_at = Some(Duration::ZERO);
        let mut second = LayerSurface::default();
        second.pacing.mark_dirty();
        second.frame_submitted_at = Some(Duration::from_millis(100));
        bars.push(Bar {
            output_global: 1,
            surface: first,
        });
        bars.push(Bar {
            output_global: 2,
            surface: second,
        });

        assert_eq!(
            bars.frame_recovery_remaining(Duration::from_millis(120)),
            Some(Duration::from_millis(30))
        );
    }

    #[test]
    fn a_null_proxy_never_matches_a_bar() {
        let mut bars = Bars::default();
        bars.push(Bar {
            output_global: 1,
            surface: LayerSurface::default(),
        });

        // Default surfaces hold null proxies, and a null must never be mistaken for a match.
        assert!(bars.find_surface(std::ptr::null_mut()).is_none());
        assert!(bars.find_layer(std::ptr::null_mut()).is_none());
        assert!(!bars.retire_frame(std::ptr::null_mut()));
    }

    #[test]
    fn selective_workspace_and_motion_dirtying_only_marks_affected_outputs() {
        let mut bars = Bars::default();
        for global in [1_u32, 2, 3] {
            bars.push(Bar {
                output_global: global,
                surface: LayerSurface::default(),
            });
        }
        let name_of = |global: u32| match global {
            1 => "DP-1",
            2 => "HDMI-A-1",
            3 => "DP-2",
            _ => "",
        };
        let clear = |bars: &mut Bars| {
            for bar in bars.bars_mut() {
                bar.surface.pacing.mark_render_succeeded();
            }
        };
        let dirty = |bars: &Bars| -> [bool; 3] {
            [
                bars.bars()[0].surface.pacing.is_dirty(),
                bars.bars()[1].surface.pacing.is_dirty(),
                bars.bars()[2].surface.pacing.is_dirty(),
            ]
        };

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
        assert!(bars.adopt_workspaces(workspaces, monitors, Some("DP-1"), Duration::ZERO));
        bars.mark_pending_workspace_outputs_dirty(name_of, false);
        assert_eq!(dirty(&bars), [true, true, true]);

        // Switching workspace on DP-1 while DP-1 stays focused dirties only DP-1.
        clear(&mut bars);
        let t1 = Duration::from_millis(50);
        assert_eq!(
            bars.adopt_focus_event("DP-1", 2, Some("DP-1"), t1),
            FocusAdoption::Changed
        );
        bars.mark_pending_workspace_outputs_dirty(name_of, true);
        assert_eq!(dirty(&bars), [true, false, false]);

        // While DP-1's pill animates, only DP-1 is marked dirty; when motion ends, DP-1 gets one
        // final settled redraw and subsequent ticks dirty nothing.
        clear(&mut bars);
        bars.mark_moving_outputs_dirty(t1 + Duration::from_millis(20), name_of);
        assert_eq!(dirty(&bars), [true, false, false]);

        clear(&mut bars);
        bars.mark_moving_outputs_dirty(t1 + motion::SHORT + Duration::from_millis(1), name_of);
        assert_eq!(dirty(&bars), [true, false, false]);

        clear(&mut bars);
        bars.mark_moving_outputs_dirty(t1 + motion::SHORT + Duration::from_millis(20), name_of);
        assert_eq!(dirty(&bars), [false, false, false]);

        // Moving monitor focus from DP-1 to HDMI-A-1 dirties DP-1 and HDMI-A-1, never DP-2.
        clear(&mut bars);
        assert_eq!(
            bars.adopt_focus_event("HDMI-A-1", 3, Some("HDMI-A-1"), t1 + motion::SHORT),
            FocusAdoption::Changed
        );
        bars.mark_pending_workspace_outputs_dirty(name_of, true);
        assert_eq!(dirty(&bars), [true, true, false]);

        // Resolving urgency on workspace 1 (DP-1) dirties only DP-1.
        clear(&mut bars);
        assert!(bars.resolve_urgent(&[1]));
        bars.mark_pending_workspace_outputs_dirty(name_of, false);
        assert_eq!(dirty(&bars), [true, false, false]);
    }
}
