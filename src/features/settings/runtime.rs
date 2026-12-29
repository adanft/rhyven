//! Overlay host for the live settings panel: handles input, debounced atomic writes, and
//! keyboard/pointer interaction.

use super::model::{Change, LaneView, SettingsModel, Tab};
use super::scene::{self, Layout, SliderId, Target, ToggleId, View};
use crate::features::bar::config::BarConfig;
use crate::features::lockscreen::config::SessionConfig;
use crate::platform::preferences;
use crate::platform::xkb::{KeyAction, KeyInput};
use crate::runtime::overlay::{
    FeatureSources, OverlayClipboardCompletion, OverlayEffect, OverlayFeature, OverlayScene,
    OverlaySession, PointerButton, PointerCursor, SessionInputEvent, editor,
};
use crate::shared::ui::{Rect, TextInput};
use crate::theme::Theme;
use std::time::{Duration, Instant};

/// Coalesces continuous slider drags before writing to disk, matching the resident's inotify
/// settle window and preventing swap/write storms during dragging.
const WRITE_DEBOUNCE: Duration = Duration::from_millis(60);

enum Persistence {
    Preferences,
    #[cfg(test)]
    Memory {
        bar_writes: Vec<BarConfig>,
        session_writes: Vec<SessionConfig>,
        fail_writes: bool,
    },
}

impl Persistence {
    fn save_bar(&mut self, config: &BarConfig) -> Result<(), String> {
        match self {
            Self::Preferences => preferences::set_bar_config(config),
            #[cfg(test)]
            Self::Memory {
                bar_writes,
                fail_writes,
                ..
            } => {
                if *fail_writes {
                    Err("disk full".to_owned())
                } else {
                    bar_writes.push(config.clone());
                    Ok(())
                }
            }
        }
    }

    fn save_session(&mut self, config: &SessionConfig) -> Result<(), String> {
        match self {
            Self::Preferences => preferences::set_session_config(config),
            #[cfg(test)]
            Self::Memory {
                session_writes,
                fail_writes,
                ..
            } => {
                if *fail_writes {
                    Err("disk full".to_owned())
                } else {
                    session_writes.push(config.clone());
                    Ok(())
                }
            }
        }
    }
}

pub(crate) struct SettingsFeature {
    model: SettingsModel,
    theme: Theme,
    width: i32,
    height: i32,
    scroll: usize,
    hover: Option<Target>,
    focus: Option<Target>,
    editor: editor::Interaction,
    pointer: Option<(f32, f32)>,
    dragging: Option<SliderId>,
    pending_font_change: Option<Option<String>>,
    dirty_bar_at: Option<Instant>,
    dirty_session_at: Option<Instant>,
    error: Option<String>,
    cached_layout: Option<(i32, i32, Layout)>,
    persistence: Persistence,
}

impl Default for SettingsFeature {
    fn default() -> Self {
        Self::with_state(
            preferences::bar_config(),
            preferences::session_config(),
            crate::platform::font::installed_families(),
            preferences::current_theme(),
            Persistence::Preferences,
        )
    }
}

impl Drop for SettingsFeature {
    fn drop(&mut self) {
        self.flush_all();
    }
}

impl SettingsFeature {
    fn with_state(
        bar: BarConfig,
        session: SessionConfig,
        available_fonts: Vec<String>,
        theme: Theme,
        persistence: Persistence,
    ) -> Self {
        Self {
            model: SettingsModel::with_fonts(bar, session, available_fonts),
            theme,
            width: 0,
            height: 0,
            scroll: 0,
            hover: None,
            focus: None,
            editor: editor::Interaction::default(),
            pointer: None,
            dragging: None,
            pending_font_change: None,
            dirty_bar_at: None,
            dirty_session_at: None,
            error: None,
            cached_layout: None,
            persistence,
        }
    }

    fn effective_size(&self) -> (i32, i32) {
        let width = if self.width > 0 { self.width } else { 1920 };
        let height = if self.height > 0 { self.height } else { 1080 };
        (width, height)
    }

    fn invalidate_layout(&mut self) {
        self.cached_layout = None;
    }

    /// Returns the cached layout for the current surface size, recomputing only after model,
    /// scroll, or surface-size changes. Avoids rebuilding the full font/row list on high-rate
    /// pointer motion and hover redraws.
    fn ensure_layout(&mut self) -> &Layout {
        let (width, height) = self.effective_size();
        let needs_rebuild = !matches!(
            self.cached_layout,
            Some((cached_w, cached_h, _)) if cached_w == width && cached_h == height
        );
        if needs_rebuild {
            let layout = Layout::compute(width, height, &self.model, self.scroll);
            self.cached_layout = Some((width, height, layout));
        }
        &self
            .cached_layout
            .as_ref()
            .expect("cached layout just populated")
            .2
    }

    fn reconcile_layout(&mut self) {
        self.invalidate_layout();
        let (scroll, focus_valid, next_hover) = {
            let focus = self.focus;
            let pointer = self.pointer;
            let layout = self.ensure_layout();
            let focus_valid = focus.is_some_and(|target| layout.targets().contains(&target));
            let next_hover = pointer.and_then(|(x, y)| layout.target_at(x, y));
            (layout.scroll, focus_valid, next_hover)
        };
        if self.scroll != scroll {
            self.scroll = scroll;
            self.invalidate_layout();
        }
        if !focus_valid {
            self.focus = None;
        }
        self.hover = next_hover;
    }

    fn commit_change(&mut self, change: Change, immediate: bool, now: Instant) {
        if !change.any() {
            return;
        }
        if immediate {
            if change.bar {
                self.dirty_bar_at = None;
                self.write_bar_now();
            }
            if change.session {
                self.dirty_session_at = None;
                self.write_session_now();
            }
        } else {
            if change.bar {
                self.dirty_bar_at.get_or_insert(now + WRITE_DEBOUNCE);
            }
            if change.session {
                self.dirty_session_at.get_or_insert(now + WRITE_DEBOUNCE);
            }
        }
    }

    fn write_bar_now(&mut self) {
        match self.persistence.save_bar(&self.model.bar) {
            Ok(()) => self.error = None,
            Err(error) => {
                crate::platform::log::line(
                    crate::platform::log::Level::Error,
                    "settings.bar",
                    &error,
                );
                self.error = Some(error);
            }
        }
    }

    fn write_session_now(&mut self) {
        match self.persistence.save_session(&self.model.session) {
            Ok(()) => self.error = None,
            Err(error) => {
                crate::platform::log::line(
                    crate::platform::log::Level::Error,
                    "settings.session",
                    &error,
                );
                self.error = Some(error);
            }
        }
    }

    fn flush_due(&mut self, now: Instant) -> bool {
        let had_error = self.error.clone();
        if self.dirty_bar_at.is_some_and(|due| now >= due) {
            self.dirty_bar_at = None;
            self.write_bar_now();
        }
        if self.dirty_session_at.is_some_and(|due| now >= due) {
            self.dirty_session_at = None;
            self.write_session_now();
        }
        self.error != had_error
    }

    fn flush_all(&mut self) {
        if self.dirty_bar_at.take().is_some() {
            self.write_bar_now();
        }
        if self.dirty_session_at.take().is_some() {
            self.write_session_now();
        }
    }

    fn next_write_timeout(&self, now: Instant) -> Option<Duration> {
        let soonest = match (self.dirty_bar_at, self.dirty_session_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        };
        soonest.map(|due| due.saturating_duration_since(now))
    }

    fn set_slider_value(&mut self, slider: SliderId, value: u32, immediate: bool) -> OverlayEffect {
        let change = match slider {
            SliderId::Bar(metric) => self.model.set_metric(metric, value),
            SliderId::IdleMinutes => self.model.set_idle_lock_minutes(value),
        };
        if !change.any() {
            return OverlayEffect::None;
        }
        self.invalidate_layout();
        self.commit_change(change, immediate, Instant::now());
        OverlayEffect::Redraw
    }

    fn step_slider(&mut self, slider: SliderId, delta: i32, immediate: bool) -> OverlayEffect {
        let change = match slider {
            SliderId::Bar(metric) => self.model.step_metric(metric, delta),
            SliderId::IdleMinutes => self.model.step_idle_lock_minutes(delta),
        };
        if !change.any() {
            return OverlayEffect::None;
        }
        self.commit_change(change, immediate, Instant::now());
        self.reconcile_layout();
        OverlayEffect::Redraw
    }

    fn apply_font_family(&mut self, next: Option<String>) -> OverlayEffect {
        let change = self.model.set_font_family(next);
        if !change.any() {
            return OverlayEffect::None;
        }
        self.pending_font_change = Some(self.model.session.font_family().map(str::to_owned));
        self.commit_change(change, true, Instant::now());
        self.reconcile_layout();
        OverlayEffect::Redraw
    }

    fn font_boundary(&mut self, x: i32, y: i32) -> Option<usize> {
        let field = self
            .ensure_layout()
            .font_field()?
            .text_area(!self.model.font_query().text().is_empty());
        self.editor.boundary(self.model.font_query(), field, x, y)
    }

    fn query_changed(&mut self) -> OverlayEffect {
        self.focus = Some(Target::FontSearch);
        self.scroll = 0;
        self.reconcile_layout();
        OverlayEffect::Redraw
    }

    fn edit_font(&mut self, input: &KeyInput) -> OverlayEffect {
        let change = self
            .model
            .edit_font_query(|query| self.editor.handle_key(query, input));
        match change {
            editor::Change::Value => self.query_changed(),
            editor::Change::Selection => OverlayEffect::Redraw,
            editor::Change::None | editor::Change::Passed => OverlayEffect::None,
        }
    }

    fn activate(&mut self, target: Target) -> OverlayEffect {
        match target {
            Target::Close => {
                self.flush_all();
                OverlayEffect::Dismiss
            }
            Target::Reset => {
                let previous_font = self.model.session.font_family().map(str::to_owned);
                let change = match self.model.tab {
                    Tab::General => self.model.reset_general(),
                    Tab::Bar => self.model.reset_bar_shape(),
                    Tab::Modules => self.model.reset_bar_modules(),
                    Tab::Session => self.model.reset_session(),
                };
                if !change.any() {
                    return OverlayEffect::None;
                }
                let next_font = self.model.session.font_family().map(str::to_owned);
                if next_font != previous_font {
                    self.pending_font_change = Some(next_font);
                }
                self.commit_change(change, true, Instant::now());
                self.reconcile_layout();
                OverlayEffect::Redraw
            }
            Target::Tab(tab) => {
                if self.model.tab == tab {
                    return OverlayEffect::None;
                }
                self.flush_all();
                self.model.tab = tab;
                self.scroll = 0;
                self.dragging = None;
                self.editor.cancel();
                self.reconcile_layout();
                OverlayEffect::Redraw
            }
            Target::Language(language) => {
                let change = self.model.set_language(language);
                if !change.any() {
                    return OverlayEffect::None;
                }
                self.commit_change(change, true, Instant::now());
                self.reconcile_layout();
                OverlayEffect::Redraw
            }
            Target::FontDefault => self.apply_font_family(None),
            Target::FontSearch => {
                self.focus = Some(target);
                OverlayEffect::Redraw
            }
            Target::FontSearchClear => {
                if !self.model.edit_font_query(TextInput::clear) {
                    return OverlayEffect::None;
                }
                self.query_changed()
            }
            Target::FontOption(index) => {
                let Some(family) = self.ensure_layout().font_option(index) else {
                    return OverlayEffect::None;
                };
                self.apply_font_family(family)
            }
            Target::LaneView(view) => {
                if self.model.lane_view == view {
                    return OverlayEffect::None;
                }
                self.model.lane_view = view;
                self.scroll = 0;
                self.reconcile_layout();
                OverlayEffect::Redraw
            }
            Target::AutoPlates => {
                let Some(lane) = self.model.lane_view.lane() else {
                    return OverlayEffect::None;
                };
                let change = self.model.reset_lane_auto_plates(lane);
                if !change.any() {
                    return OverlayEffect::None;
                }
                self.commit_change(change, true, Instant::now());
                self.reconcile_layout();
                OverlayEffect::Redraw
            }
            Target::DefaultBare => {
                let change = self.model.reset_bare_default();
                if !change.any() {
                    return OverlayEffect::None;
                }
                self.commit_change(change, true, Instant::now());
                self.reconcile_layout();
                OverlayEffect::Redraw
            }
            Target::Toggle(toggle) => {
                let change = match toggle {
                    ToggleId::BarBackground => self.model.toggle_bar_background(),
                    ToggleId::LockBeforeSuspend => self.model.toggle_lock_before_suspend(),
                    ToggleId::IdleEnabled => self.model.toggle_idle_lock(),
                };
                self.commit_change(change, true, Instant::now());
                self.reconcile_layout();
                OverlayEffect::Redraw
            }
            Target::Slider(_) => OverlayEffect::None,
            Target::Step(slider, delta) => self.step_slider(slider, delta, true),
            Target::ModuleMove(slot, delta) => {
                let Some(lane) = self.model.lane_view.lane() else {
                    return OverlayEffect::None;
                };
                let change = self.model.move_slot_in_lane(lane, slot, delta);
                if !change.any() {
                    return OverlayEffect::None;
                }
                self.commit_change(change, true, Instant::now());
                self.reconcile_layout();
                OverlayEffect::Redraw
            }
            Target::ModuleGroup(slot) => {
                let Some(lane) = self.model.lane_view.lane() else {
                    return OverlayEffect::None;
                };
                let change = self.model.toggle_group_with_previous(lane, slot);
                if !change.any() {
                    return OverlayEffect::None;
                }
                self.commit_change(change, true, Instant::now());
                self.reconcile_layout();
                OverlayEffect::Redraw
            }
            Target::MediaMode => {
                use crate::features::bar::config::MediaMode;
                self.model.bar.media_mode = match self.model.bar.media_mode {
                    MediaMode::Compact => MediaMode::Normal,
                    MediaMode::Normal => MediaMode::Full,
                    MediaMode::Full => MediaMode::Compact,
                };
                self.commit_change(Change::BAR, true, Instant::now());
                self.reconcile_layout();
                OverlayEffect::Redraw
            }
            Target::ModulePlate(slot) => {
                let change = self.model.toggle_slot_plate(slot);
                self.commit_change(change, true, Instant::now());
                self.reconcile_layout();
                OverlayEffect::Redraw
            }
            Target::ModuleLane(slot, dest) => {
                let change = self.model.move_slot_to(slot, dest);
                if !change.any() {
                    return OverlayEffect::None;
                }
                self.commit_change(change, true, Instant::now());
                self.reconcile_layout();
                OverlayEffect::Redraw
            }
        }
    }

    fn move_focus(&mut self, delta: isize) -> OverlayEffect {
        let focus = self.focus;
        let next = {
            let layout = self.ensure_layout();
            let targets = layout.targets();
            let Some(count) = isize::try_from(targets.len()).ok().filter(|n| *n > 0) else {
                return OverlayEffect::None;
            };
            let current = focus
                .and_then(|focused| targets.iter().position(|candidate| *candidate == focused));
            let next_index = match current {
                Some(pos) => (isize::try_from(pos).unwrap_or(0) + delta).rem_euclid(count) as usize,
                None if delta < 0 => targets.len() - 1,
                None => 0,
            };
            let target = targets[next_index];
            (target, layout.reveal_target(target))
        };
        self.focus = Some(next.0);
        if self.scroll != next.1 {
            self.scroll = next.1;
            self.invalidate_layout();
        }
        OverlayEffect::Redraw
    }

    fn focus_edge(&mut self, first: bool) -> OverlayEffect {
        let next = {
            let layout = self.ensure_layout();
            let targets = layout.targets();
            let target = if first {
                targets.first().copied()
            } else {
                targets.last().copied()
            };
            let Some(target) = target else {
                return OverlayEffect::None;
            };
            (target, layout.reveal_target(target))
        };
        self.focus = Some(next.0);
        if self.scroll != next.1 {
            self.scroll = next.1;
            self.invalidate_layout();
        }
        OverlayEffect::Redraw
    }

    fn handle_horizontal_key(&mut self, delta: i32) -> OverlayEffect {
        match self.focus {
            Some(Target::Slider(slider)) => self.step_slider(slider, delta, true),
            Some(Target::Tab(current)) => {
                let idx = Tab::ALL.iter().position(|tab| *tab == current).unwrap_or(0) as isize;
                let next =
                    Tab::ALL[(idx + delta as isize).rem_euclid(Tab::ALL.len() as isize) as usize];
                self.focus = Some(Target::Tab(next));
                self.activate(Target::Tab(next))
            }
            Some(Target::LaneView(current)) => {
                let idx = LaneView::ALL
                    .iter()
                    .position(|view| *view == current)
                    .unwrap_or(0) as isize;
                let next = LaneView::ALL
                    [(idx + delta as isize).rem_euclid(LaneView::ALL.len() as isize) as usize];
                self.focus = Some(Target::LaneView(next));
                self.activate(Target::LaneView(next))
            }
            _ => OverlayEffect::None,
        }
    }
}

impl OverlayFeature for SettingsFeature {
    fn editor(&mut self) -> Option<&mut editor::Interaction> {
        (self.model.tab == Tab::General).then_some(&mut self.editor)
    }

    fn clipboard_completed(&mut self, completion: OverlayClipboardCompletion) -> OverlayEffect {
        if self.focus == Some(Target::FontSearch)
            && self.model.tab == Tab::General
            && self
                .model
                .edit_font_query(|query| editor::complete(query, completion))
        {
            self.query_changed()
        } else {
            OverlayEffect::None
        }
    }

    fn resized(&mut self, width: i32, height: i32) {
        self.width = width;
        self.height = height;
        self.reconcile_layout();
    }

    fn panel_bounds(&self, width: i32, height: i32) -> Rect {
        if let Some((cached_w, cached_h, layout)) = &self.cached_layout
            && *cached_w == width
            && *cached_h == height
        {
            return layout.panel;
        }
        Layout::compute(width, height, &self.model, self.scroll).panel
    }

    fn hovered_cursor(&self) -> Option<PointerCursor> {
        if self.dragging.is_some() {
            return Some(PointerCursor::Pointer);
        }
        match self.hover {
            Some(Target::FontSearch) => Some(PointerCursor::Text),
            Some(_) => Some(PointerCursor::Pointer),
            None => None,
        }
    }

    fn take_ui_font_change(&mut self) -> Option<Option<String>> {
        self.pending_font_change.take()
    }

    fn prepare_sources(&mut self) -> FeatureSources {
        FeatureSources {
            fds: Vec::new(),
            timeout: self.next_write_timeout(Instant::now()),
        }
    }

    fn sources_ready(&mut self, _revents: &[i16]) -> OverlayEffect {
        if self.flush_due(Instant::now()) {
            OverlayEffect::Redraw
        } else {
            OverlayEffect::None
        }
    }

    fn handle_input(&mut self, event: SessionInputEvent) -> OverlayEffect {
        match event {
            SessionInputEvent::PointerMoved { x, y } => {
                let (fx, fy) = (x as f32, y as f32);
                self.pointer = Some((fx, fy));
                if self.focus == Some(Target::FontSearch) && self.editor.pointer.dragging() {
                    let at = self.font_boundary(x, y);
                    if self
                        .model
                        .edit_font_query(|query| self.editor.pointer.moved(query, at))
                    {
                        return OverlayEffect::Redraw;
                    }
                }
                if let Some(slider) = self.dragging {
                    let value = self.ensure_layout().slider_value_at(slider, fx);
                    return match value {
                        Some(value) => self.set_slider_value(slider, value, false),
                        None => OverlayEffect::None,
                    };
                }
                let next = self.ensure_layout().target_at(fx, fy);
                if next != self.hover {
                    self.hover = next;
                    OverlayEffect::Redraw
                } else {
                    OverlayEffect::None
                }
            }
            SessionInputEvent::PointerLeft => {
                self.editor.cancel();
                self.pointer = None;
                if self.hover.take().is_some() {
                    OverlayEffect::Redraw
                } else {
                    OverlayEffect::None
                }
            }
            SessionInputEvent::PointerPressed {
                button,
                x,
                y,
                time_millis,
                ..
            } => {
                let (fx, fy) = (x as f32, y as f32);
                self.pointer = Some((fx, fy));
                let (inside_panel, target) = {
                    let layout = self.ensure_layout();
                    (layout.panel.contains(fx, fy), layout.target_at(fx, fy))
                };
                if !inside_panel {
                    self.flush_all();
                    return OverlayEffect::Dismiss;
                }
                if button != PointerButton::Left {
                    return OverlayEffect::None;
                }
                let had_focus = self.focus.take().is_some();
                if target == Some(Target::FontSearch) {
                    if let Some(at) = self.font_boundary(x, y) {
                        self.model.edit_font_query(|query| {
                            self.editor.press(query, at, time_millis, x, y)
                        });
                    }
                } else {
                    self.editor.cancel();
                }
                let Some(target) = target else {
                    return if had_focus {
                        OverlayEffect::Redraw
                    } else {
                        OverlayEffect::None
                    };
                };
                if let Target::Slider(slider) = target {
                    self.dragging = Some(slider);
                    let value = self.ensure_layout().slider_value_at(slider, fx);
                    let effect = match value {
                        Some(value) => self.set_slider_value(slider, value, false),
                        None => OverlayEffect::Redraw,
                    };
                    return if had_focus && effect == OverlayEffect::None {
                        OverlayEffect::Redraw
                    } else {
                        effect
                    };
                }
                let effect = self.activate(target);
                if had_focus && effect == OverlayEffect::None {
                    OverlayEffect::Redraw
                } else {
                    effect
                }
            }
            SessionInputEvent::PointerReleased { button, .. } => {
                if button == PointerButton::Left {
                    self.editor.pointer.released();
                }
                if button == PointerButton::Left && self.dragging.take().is_some() {
                    self.flush_all();
                }
                OverlayEffect::None
            }
            SessionInputEvent::PointerScrolled { rows } => {
                if rows == 0 {
                    return OverlayEffect::None;
                }
                let next = self.ensure_layout().scroll_by(rows);
                if next != self.scroll {
                    self.scroll = next;
                    self.reconcile_layout();
                    OverlayEffect::Redraw
                } else {
                    OverlayEffect::None
                }
            }
            SessionInputEvent::Key { input, .. } => match input {
                KeyInput::Action(KeyAction::Dismiss) => {
                    if self.model.tab == Tab::General
                        && self.model.edit_font_query(TextInput::clear)
                    {
                        return self.query_changed();
                    }
                    self.flush_all();
                    OverlayEffect::Dismiss
                }
                KeyInput::Action(KeyAction::Tab | KeyAction::Down) => {
                    self.editor.cancel();
                    self.move_focus(1)
                }
                KeyInput::Action(KeyAction::Backtab | KeyAction::Up) => {
                    self.editor.cancel();
                    self.move_focus(-1)
                }
                input
                    if self.model.tab == Tab::General && self.focus == Some(Target::FontSearch) =>
                {
                    self.edit_font(&input)
                }
                KeyInput::Action(KeyAction::Home { .. }) => self.focus_edge(true),
                KeyInput::Action(KeyAction::End { .. }) => self.focus_edge(false),
                KeyInput::Action(KeyAction::Left { .. }) => self.handle_horizontal_key(-1),
                KeyInput::Action(KeyAction::Right { .. }) => self.handle_horizontal_key(1),
                KeyInput::Action(KeyAction::Activate) => self
                    .focus
                    .map_or(OverlayEffect::None, |target| self.activate(target)),
                KeyInput::Text(text)
                    if text == " " && self.focus.is_some_and(|t| t != Target::FontSearch) =>
                {
                    self.focus
                        .map_or(OverlayEffect::None, |target| self.activate(target))
                }
                KeyInput::Text(_)
                | KeyInput::ComposedText(_)
                | KeyInput::Action(KeyAction::Backspace { .. })
                    if self.model.tab == Tab::General =>
                {
                    self.edit_font(&input)
                }
                _ => OverlayEffect::None,
            },
            SessionInputEvent::CaretVisibilityChanged => {
                if self.model.tab == Tab::General && self.focus == Some(Target::FontSearch) {
                    OverlayEffect::Redraw
                } else {
                    OverlayEffect::None
                }
            }
            SessionInputEvent::KeyboardFocused { .. } | SessionInputEvent::KeyboardUnfocused => {
                OverlayEffect::None
            }
        }
    }

    fn scene(&self, width: i32, height: i32, caret_visible: bool) -> OverlayScene {
        let fresh;
        let layout = match &self.cached_layout {
            Some((cached_w, cached_h, layout)) if *cached_w == width && *cached_h == height => {
                layout
            }
            _ => {
                fresh = Layout::compute(width, height, &self.model, self.scroll);
                &fresh
            }
        };
        scene::compose(View {
            layout,
            theme: &self.theme,
            hover: self.hover,
            focus: self.focus,
            font_line: self.editor.line(
                self.model.font_query(),
                caret_visible && self.focus == Some(Target::FontSearch),
            ),
            error: self.error.as_deref(),
        })
    }
}

pub(crate) fn run(control: crate::platform::control::Server) -> Result<(), String> {
    OverlaySession::with_control(SettingsFeature::default(), control).run()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::bar::config::Slot;
    use crate::features::bar::model::ModuleId;
    use crate::runtime::overlay::OverlayClipboardIntent;

    fn test_feature() -> SettingsFeature {
        let mut feature = SettingsFeature::with_state(
            BarConfig::standard(),
            SessionConfig::standard(),
            vec!["Inter".into(), "JetBrains Mono".into(), "Noto Sans".into()],
            Theme::DEFAULT,
            Persistence::Memory {
                bar_writes: Vec::new(),
                session_writes: Vec::new(),
                fail_writes: false,
            },
        );
        feature.resized(1920, 1080);
        feature
    }

    fn writes(feature: &SettingsFeature) -> (&[BarConfig], &[SessionConfig]) {
        match &feature.persistence {
            Persistence::Memory {
                bar_writes,
                session_writes,
                ..
            } => (bar_writes, session_writes),
            Persistence::Preferences => unreachable!(),
        }
    }

    #[test]
    fn discrete_toggle_writes_immediately_while_slider_drag_debounces_and_flushes_on_release() {
        let mut feature = test_feature();
        feature.activate(Target::Tab(Tab::Bar));

        // Discrete toggle persists immediately to bar.toml only.
        assert_eq!(
            feature.activate(Target::Toggle(ToggleId::BarBackground)),
            OverlayEffect::Redraw
        );
        assert_eq!(writes(&feature).0.len(), 1);
        assert!(writes(&feature).0[0].shape.ground);
        assert!(writes(&feature).1.is_empty());
        assert!(feature.prepare_sources().timeout.is_none());

        // Dragging a slider schedules one debounced write and does not spam disk immediately.
        let metric = super::super::model::BarMetric::MarginTop;
        let slider = SliderId::Bar(metric);
        feature.dragging = Some(slider);
        assert_eq!(
            feature.set_slider_value(slider, 18, false),
            OverlayEffect::Redraw
        );
        assert_eq!(
            feature.set_slider_value(slider, 22, false),
            OverlayEffect::Redraw
        );
        assert_eq!(writes(&feature).0.len(), 1);
        assert!(feature.prepare_sources().timeout.is_some());

        // Releasing flushes the final value immediately and clears timeout so idle wakes stop.
        feature.handle_input(SessionInputEvent::PointerReleased {
            serial: 1,
            time_millis: 1,
            x: 0,
            y: 0,
            button: PointerButton::Left,
        });
        assert_eq!(writes(&feature).0.len(), 2);
        assert_eq!(writes(&feature).0[1].shape.margin.top, 22.0);
        assert!(feature.prepare_sources().timeout.is_none());
    }

    #[test]
    fn media_mode_is_reachable_after_adding_the_module_and_persists_in_bar_settings() {
        use crate::features::bar::config::MediaMode;
        let mut feature = test_feature();
        feature.activate(Target::Tab(Tab::Modules));
        feature.activate(Target::ModuleLane(
            Slot::Fixed(ModuleId::Media),
            LaneView::Center,
        ));
        feature.activate(Target::LaneView(LaneView::Center));
        assert!(
            feature
                .ensure_layout()
                .targets()
                .contains(&Target::MediaMode)
        );
        for mode in [MediaMode::Full, MediaMode::Compact, MediaMode::Normal] {
            feature.activate(Target::MediaMode);
            assert_eq!(writes(&feature).0.last().unwrap().media_mode, mode);
        }
        assert!(writes(&feature).1.is_empty());
    }

    #[test]
    fn session_controls_and_module_controls_persist_to_their_own_config_files() {
        let mut feature = test_feature();

        // Switch to Modules, move window-title into Center, toggle plate.
        assert_eq!(
            feature.activate(Target::Tab(Tab::Modules)),
            OverlayEffect::Redraw
        );
        assert_eq!(
            feature.activate(Target::LaneView(LaneView::Hidden)),
            OverlayEffect::Redraw
        );
        let wt = Slot::Fixed(ModuleId::WindowTitle);
        assert_eq!(
            feature.activate(Target::ModuleLane(wt, LaneView::Center)),
            OverlayEffect::Redraw
        );
        assert_eq!(writes(&feature).0.len(), 1);
        assert!(writes(&feature).1.is_empty());

        // Switch to Session tab, toggle lock-before-suspend and adjust idle timeout via step.
        assert_eq!(
            feature.activate(Target::Tab(Tab::Session)),
            OverlayEffect::Redraw
        );
        assert_eq!(
            feature.activate(Target::Toggle(ToggleId::LockBeforeSuspend)),
            OverlayEffect::Redraw
        );
        assert_eq!(
            feature.activate(Target::Step(SliderId::IdleMinutes, 5)),
            OverlayEffect::Redraw
        );
        assert_eq!(writes(&feature).1.len(), 2);
        assert_eq!(writes(&feature).1[1], SessionConfig::new(15, false));
    }

    #[test]
    fn font_search_filters_on_paste_undo_and_redo_without_writing_preferences() {
        let mut feature = test_feature();
        feature.activate(Target::FontSearch);
        let key = |action| SessionInputEvent::Key {
            serial: 1,
            input: KeyInput::Action(action),
            reset_caret: false,
        };
        feature.handle_input(key(KeyAction::Paste));
        assert!(matches!(
            feature.take_clipboard_intent(),
            Some(OverlayClipboardIntent::Read)
        ));
        feature.clipboard_completed(OverlayClipboardCompletion::Read(Some("inter".into())));
        assert_eq!(feature.model.filtered_fonts().1, ["Inter"]);
        feature.handle_input(key(KeyAction::SelectAll));
        feature.handle_input(SessionInputEvent::Key {
            serial: 2,
            input: KeyInput::ComposedText("noto".into()),
            reset_caret: true,
        });
        assert_eq!(feature.model.filtered_fonts().1, ["Noto Sans"]);
        feature.handle_input(key(KeyAction::Undo));
        assert_eq!(feature.model.font_query().selected_text(), Some("inter"));
        assert_eq!(feature.model.filtered_fonts().1, ["Inter"]);
        feature.handle_input(key(KeyAction::Redo));
        assert_eq!(feature.model.filtered_fonts().1, ["Noto Sans"]);
        assert_eq!(
            feature.handle_input(key(KeyAction::Dismiss)),
            OverlayEffect::Redraw
        );
        assert!(feature.model.font_query().text().is_empty());
        assert_eq!(feature.model.filtered_fonts().1.len(), 3);
        assert!(writes(&feature).1.is_empty());
    }

    #[test]
    fn general_tab_persists_language_and_live_font_changes() {
        let mut feature = test_feature();
        assert_eq!(
            feature.activate(Target::Language(crate::shared::i18n::Language::Es)),
            OverlayEffect::Redraw
        );
        // Filter fonts by typing "inter", then select the first result.
        assert_eq!(
            feature.handle_input(SessionInputEvent::Key {
                serial: 1,
                input: KeyInput::Text("inter".into()),
                reset_caret: false,
            }),
            OverlayEffect::Redraw
        );
        assert_eq!(feature.model.font_query().text(), "inter");
        assert_eq!(
            feature.activate(Target::FontOption(0)),
            OverlayEffect::Redraw
        );
        assert_eq!(
            feature.take_ui_font_change(),
            Some(Some("Inter".to_owned()))
        );
        assert_eq!(writes(&feature).1.len(), 2);
        assert_eq!(
            writes(&feature).1[1],
            SessionConfig::standard()
                .with_appearance(crate::shared::i18n::Language::Es, Some("Inter".into()))
        );
    }

    #[test]
    fn mouse_wheel_scrolls_the_panel_instead_of_hijacking_hovered_sliders() {
        let mut feature = test_feature();
        let initial_margin = feature.model.bar.shape.margin.top;
        feature.hover = Some(Target::Slider(SliderId::Bar(
            super::super::model::BarMetric::MarginTop,
        )));

        feature.handle_input(SessionInputEvent::PointerScrolled { rows: 2 });
        assert_eq!(feature.model.bar.shape.margin.top, initial_margin);
        assert!(writes(&feature).0.is_empty());
    }

    #[test]
    fn escape_and_outside_click_flush_pending_writes_and_dismiss() {
        let mut feature = test_feature();
        let slider = SliderId::Bar(super::super::model::BarMetric::SpacingPlate);
        assert_eq!(
            feature.set_slider_value(slider, 14, false),
            OverlayEffect::Redraw
        );
        assert!(writes(&feature).0.is_empty());

        assert_eq!(
            feature.handle_input(SessionInputEvent::Key {
                serial: 1,
                input: KeyInput::Action(KeyAction::Dismiss),
                reset_caret: false,
            }),
            OverlayEffect::Dismiss
        );
        assert_eq!(writes(&feature).0.len(), 1);
        assert_eq!(writes(&feature).0[0].shape.spacing.plate, 14.0);

        // Outside click also dismisses cleanly.
        let mut second = test_feature();
        assert_eq!(
            second.handle_input(SessionInputEvent::PointerPressed {
                serial: 2,
                time_millis: 2,
                x: 5,
                y: 5,
                button: PointerButton::Left,
            }),
            OverlayEffect::Dismiss
        );
    }

    #[test]
    fn write_failures_surface_in_error_state_without_panicking() {
        let mut feature = SettingsFeature::with_state(
            BarConfig::standard(),
            SessionConfig::standard(),
            Vec::new(),
            Theme::DEFAULT,
            Persistence::Memory {
                bar_writes: Vec::new(),
                session_writes: Vec::new(),
                fail_writes: true,
            },
        );
        feature.resized(1920, 1080);

        feature.activate(Target::Toggle(ToggleId::BarBackground));
        assert_eq!(feature.error.as_deref(), Some("disk full"));
    }
}
