//! One status-bar surface per live output, and the clock that drives their only timed redraw.
//!
//! The bars share the runtime's poll cycle, renderer, and layer shell. This module owns which
//! outputs have a bar and what the clock currently reads; the runtime owns the Wayland calls.

use crate::bar::layout::{BAR_HEIGHT, BarZone};
use crate::bar::model::Workspace;
use crate::platform::hyprland_ipc::{parse_active_workspaces, parse_workspaces};
use crate::platform::local_time::{local_time, seconds_to_next_minute};
use crate::platform::wayland::*;
use crate::runtime::layer_surface::LayerSurface;
use std::time::Duration;

/// Anchoring to three edges makes the compositor stretch the surface across the output, so the
/// bar never has to learn the output's width to fill it.
pub(crate) const BAR_ANCHOR: u32 = 1 | 4 | 8;
/// Zero width means "as wide as the anchors imply".
pub(crate) const BAR_SIZE: (u32, u32) = (0, BAR_HEIGHT);
/// Reserving the bar's own height keeps maximized windows from sitting underneath it.
pub(crate) const BAR_EXCLUSIVE_ZONE: i32 = BAR_HEIGHT as i32;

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
    pub(crate) fn workspaces_for(&self, output: &str) -> Vec<Workspace> {
        let mut owned: Vec<_> = self
            .workspaces
            .iter()
            .filter(|workspace| workspace.output == output)
            .cloned()
            .map(|workspace| Workspace {
                urgent: self.urgent_workspaces.contains(&workspace.id),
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
    ) -> bool {
        let active = parse_active_workspaces(monitors);
        let next: Vec<_> = parse_workspaces(workspaces)
            .into_iter()
            .map(|(id, name, output, windows)| Workspace {
                focused: active
                    .iter()
                    .any(|(monitor, active_id)| *monitor == output && *active_id == id),
                output_focused: focused_output == Some(output.as_str()),
                id,
                name,
                output,
                windows,
                urgent: false,
            })
            .collect();

        let mut urgency_cleared = false;
        for workspace in next.iter().filter(|workspace| workspace.focused) {
            urgency_cleared |= self.urgent_workspaces.remove(&workspace.id);
        }

        if next == self.workspaces && !urgency_cleared {
            return false;
        }
        self.workspaces = next;
        true
    }

    /// Marks a workspace urgent from a resolved `urgent>>ADDRESS` event. Refuses one already
    /// focused, so a resolved event can never fight the invariant that a workspace you're
    /// looking at is never also urgent. Returns whether anything actually changed, so the caller
    /// knows whether to redraw.
    pub(crate) fn mark_urgent(&mut self, workspace_id: i32) -> bool {
        if self
            .workspaces
            .iter()
            .any(|workspace| workspace.id == workspace_id && workspace.focused)
        {
            return false;
        }
        self.urgent_workspaces.insert(workspace_id)
    }

    /// Forgets compositor-sourced state without touching the clock or the surfaces. Urgency goes
    /// with it: an address resolved before a compositor restart means nothing after one.
    pub(crate) fn clear_workspaces(&mut self) -> bool {
        let had = !self.workspaces.is_empty() || !self.urgent_workspaces.is_empty();
        self.workspaces.clear();
        self.urgent_workspaces.clear();
        had
    }

    pub(crate) fn mark_all_dirty(&mut self) {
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
    use crate::bar::model::ModuleId;

    #[test]
    fn the_bar_stretches_across_its_output_and_reserves_its_height() {
        // Three anchored edges plus a zero width is how a layer surface is told to span the
        // output without the client ever measuring it.
        assert_eq!(BAR_ANCHOR, 13);
        assert_eq!(BAR_SIZE, (0, BAR_HEIGHT));
        assert_eq!(BAR_EXCLUSIVE_ZONE, BAR_HEIGHT as i32);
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

    const WORKSPACES: &str = r#"[{"id": 1, "name": "1", "monitor": "DP-1"},
        {"id": 5, "name": "5", "monitor": "HDMI-A-1"},
        {"id": 2, "name": "two", "monitor": "DP-1"}]"#;
    const MONITORS: &str = r#"[{"name": "DP-1", "activeWorkspace": {"id": 2}},
        {"name": "HDMI-A-1", "activeWorkspace": {"id": 5}}]"#;

    #[test]
    fn each_bar_gets_its_own_output_in_id_order() {
        let mut bars = Bars::default();

        assert!(bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1")));

        let first = bars.workspaces_for("DP-1");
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
        let second = bars.workspaces_for("HDMI-A-1");
        assert_eq!(second.len(), 1);
        assert!(second[0].focused);
        assert!(!second[0].output_focused);
        assert!(bars.workspaces_for("absent").is_empty());
    }

    #[test]
    fn focus_changes_move_accent_eligibility_between_outputs() {
        let mut bars = Bars::default();
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"));

        assert!(bars.workspaces_for("DP-1")[1].output_focused);
        assert!(!bars.workspaces_for("HDMI-A-1")[0].output_focused);

        assert!(bars.adopt_workspaces(WORKSPACES, MONITORS, Some("HDMI-A-1")));
        assert!(!bars.workspaces_for("DP-1")[1].output_focused);
        assert!(bars.workspaces_for("HDMI-A-1")[0].output_focused);
    }

    #[test]
    fn missing_or_unknown_focus_leaves_every_output_unaccented() {
        let mut bars = Bars::default();
        assert!(bars.adopt_workspaces(WORKSPACES, MONITORS, None));
        assert!(
            bars.workspaces
                .iter()
                .all(|workspace| !workspace.output_focused)
        );

        assert!(!bars.adopt_workspaces(WORKSPACES, MONITORS, Some("unknown")));
        assert!(
            bars.workspaces
                .iter()
                .all(|workspace| !workspace.output_focused)
        );
    }

    #[test]
    fn unchanged_state_reports_no_change_so_nothing_redraws() {
        let mut bars = Bars::default();
        assert!(bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1")));

        // Events fire far more often than the state behind them actually differs.
        assert!(!bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1")));
        assert!(bars.clear_workspaces());
        assert!(!bars.clear_workspaces());
    }

    #[test]
    fn an_urgent_workspace_survives_an_unrelated_refresh() {
        let mut bars = Bars::default();
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"));

        // Workspace 1 is not the focused one on DP-1.
        assert!(bars.mark_urgent(1));
        // An unrelated refresh (same reply, nothing actually changed) must not drop it.
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"));

        assert!(bars.workspaces_for("DP-1")[0].urgent);
    }

    #[test]
    fn focusing_an_urgent_workspace_clears_it() {
        let mut bars = Bars::default();
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"));
        bars.mark_urgent(1);

        const REFOCUSED: &str = r#"[{"name": "DP-1", "activeWorkspace": {"id": 1}},
            {"name": "HDMI-A-1", "activeWorkspace": {"id": 5}}]"#;
        bars.adopt_workspaces(WORKSPACES, REFOCUSED, Some("DP-1"));

        let workspace = &bars.workspaces_for("DP-1")[0];
        assert!(workspace.focused);
        assert!(!workspace.urgent);
    }

    #[test]
    fn a_workspace_already_focused_cannot_be_marked_urgent() {
        let mut bars = Bars::default();
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"));

        // Workspace 2 is the focused one on DP-1.
        assert!(!bars.mark_urgent(2));
        assert!(!bars.workspaces_for("DP-1")[1].urgent);
    }

    #[test]
    fn losing_the_compositor_stream_forgets_urgency_too() {
        let mut bars = Bars::default();
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"));
        bars.mark_urgent(1);

        assert!(bars.clear_workspaces());
        bars.adopt_workspaces(WORKSPACES, MONITORS, Some("DP-1"));

        assert!(!bars.workspaces_for("DP-1")[0].urgent);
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
}
