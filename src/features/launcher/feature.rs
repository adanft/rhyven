//! Pure launcher state transitions and immediate requests.

use crate::features::launcher::ui::{AppGrid, Panel};
use crate::platform::apps::AppEntry;
use crate::platform::preferences;
use crate::platform::xkb::{KeyAction, KeyInput};
use crate::runtime::overlay::{
    OverlayClipboardCompletion, OverlayClipboardIntent, OverlayEffect, OverlayFeature,
    OverlayScene, PointerCursor, SessionInputEvent, TextCursorMapFeedback, TextLineMetricsFeedback,
};
use crate::shared::ui::{EditAction, InputViewport, LineMetrics, Rect, TextCursorMap, TextInput};
use crate::theme::{Theme, ThemeId};

const DOUBLE_CLICK_INTERVAL_MILLIS: u32 = 400;
const DOUBLE_CLICK_DISTANCE: i32 = 4;

#[derive(Debug)]
pub(super) enum LauncherInput {
    Resized {
        width: i32,
        height: i32,
    },
    PointerMoved {
        x: i32,
        y: i32,
        text_boundary: Option<usize>,
    },
    PointerPressed {
        time_millis: u32,
        text_boundary: Option<usize>,
    },
    PointerReleased,
    PointerScroll {
        rows: i32,
    },
    Key(KeyInput),
    ShapedQuery(ShapedQueryFact),
    PasteCompleted(Option<String>),
    ClipboardWriteCompleted {
        cut: bool,
        succeeded: bool,
    },
    LaunchCompleted {
        succeeded: bool,
    },
}

#[derive(Debug)]
pub(super) struct ShapedQueryFact {
    cursor_map: TextCursorMap,
}

impl ShapedQueryFact {
    pub(super) fn from_session(feedback: TextCursorMapFeedback) -> Self {
        Self {
            cursor_map: feedback.into_cursor_map(),
        }
    }
    #[cfg(test)]
    pub(super) fn from_cursor_map(cursor_map: TextCursorMap) -> Self {
        Self { cursor_map }
    }
}

#[derive(Debug, Clone)]
pub(super) enum LauncherIntent {
    WriteClipboard { text: String, cut: bool },
    ReadClipboard,
    LaunchDesktopEntry(AppEntry),
}

#[derive(Debug)]
pub(super) struct LauncherOutput {
    pub(super) effect: OverlayEffect,
    pub(super) intent: Option<LauncherIntent>,
}

impl LauncherOutput {
    const fn none() -> Self {
        Self {
            effect: OverlayEffect::None,
            intent: None,
        }
    }

    const fn redraw() -> Self {
        Self {
            effect: OverlayEffect::Redraw,
            intent: None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PointerClick {
    time_millis: u32,
    x: i32,
    y: i32,
    count: u8,
}

/// Read-only launcher state consumed by the scene adapter.
pub(super) struct LauncherView<'a> {
    /// The palette this frame draws with. It rides the view because the view is already
    /// "everything the scene needs", and a theme is exactly that.
    pub(super) theme: &'a Theme,
    pub(super) query: &'a TextInput,
    pub(super) cursor_map: Option<&'a TextCursorMap>,
    pub(super) apps: &'a [AppEntry],
    pub(super) selected_app: usize,
    pub(super) hovered_app: Option<usize>,
    pub(super) app_scroll_rows: usize,
    pub(super) width: i32,
    pub(super) height: i32,
    search_line_metrics: Option<LineMetrics>,
}

impl LauncherView<'_> {
    pub(super) fn app_grid(&self) -> AppGrid {
        Panel::launcher().app_grid(self.width, self.height, self.app_scroll_rows)
    }

    pub(super) fn visible_apps(&self) -> Vec<&AppEntry> {
        self.apps
            .iter()
            .filter(|app| app.matches(self.query.text()))
            .collect()
    }

    pub(super) fn search_viewport(&self) -> Option<InputViewport> {
        self.search_line_metrics.map(|metrics| {
            Panel::launcher()
                .search_input(self.width, self.height)
                .viewport(metrics)
        })
    }
}

/// Launcher UI state without compositor, renderer, timer, clipboard, or process ownership.
pub(super) struct LauncherFeature {
    /// Resolved once, when the overlay starts. An overlay opens, is looked at, and exits.
    theme: Theme,
    apps: Vec<AppEntry>,
    query: TextInput,
    cursor_map: Option<TextCursorMap>,
    selected_app: usize,
    hovered_app: Option<usize>,
    app_scroll_rows: usize,
    width: i32,
    height: i32,
    search_line_metrics: Option<LineMetrics>,
    pointer_x: i32,
    pointer_y: i32,
    previous_pointer_click: Option<PointerClick>,
    pointer_drag_active: bool,
    pending_clipboard: Option<OverlayClipboardIntent>,
}

impl LauncherFeature {
    pub(super) fn new(apps: Vec<AppEntry>) -> Self {
        Self {
            theme: preferences::theme().map_or(Theme::DEFAULT, ThemeId::theme),
            apps,
            query: TextInput::default(),
            cursor_map: None,
            selected_app: 0,
            hovered_app: None,
            app_scroll_rows: 0,
            width: 0,
            height: 0,
            search_line_metrics: None,
            pointer_x: -1,
            pointer_y: -1,
            previous_pointer_click: None,
            pointer_drag_active: false,
            pending_clipboard: None,
        }
    }

    pub(super) fn view(&self) -> LauncherView<'_> {
        LauncherView {
            theme: &self.theme,
            query: &self.query,
            cursor_map: self.cursor_map.as_ref(),
            apps: &self.apps,
            selected_app: self.selected_app,
            hovered_app: self.hovered_app,
            app_scroll_rows: self.app_scroll_rows,
            width: self.width,
            height: self.height,
            search_line_metrics: self.search_line_metrics,
        }
    }

    pub(super) fn clear_pointer_interaction(&mut self) -> bool {
        self.pointer_drag_active = false;
        self.previous_pointer_click = None;
        self.hovered_app.take().is_some()
    }

    pub(super) fn handle(&mut self, input: LauncherInput) -> LauncherOutput {
        match input {
            LauncherInput::Resized { width, height } => {
                self.width = width;
                self.height = height;
                self.cursor_map = None;
                let count = self.visible_apps().len();
                self.reveal_selected_app(count);
                self.update_hovered_app();
                LauncherOutput::redraw()
            }
            LauncherInput::PointerMoved {
                x,
                y,
                text_boundary,
            } => {
                self.pointer_x = x;
                self.pointer_y = y;
                let hovered_changed = self.update_hovered_app();
                let changed = self.pointer_drag_active
                    && text_boundary.is_some_and(|boundary| self.query.move_to(boundary, true));
                if changed || hovered_changed {
                    LauncherOutput::redraw()
                } else {
                    LauncherOutput::none()
                }
            }
            LauncherInput::PointerPressed {
                time_millis,
                text_boundary,
            } => self.pointer_pressed(time_millis, text_boundary),
            LauncherInput::PointerReleased => {
                self.pointer_drag_active = false;
                LauncherOutput::none()
            }
            LauncherInput::PointerScroll { rows } => {
                let count = self.visible_apps().len();
                let grid = self.app_grid();
                let next = self
                    .app_scroll_rows
                    .saturating_add_signed(rows as isize)
                    .min(grid.max_scroll_rows(count));
                if next == self.app_scroll_rows {
                    LauncherOutput::none()
                } else {
                    self.app_scroll_rows = next;
                    self.update_hovered_app();
                    LauncherOutput::redraw()
                }
            }
            LauncherInput::Key(input) => self.key(input),
            LauncherInput::ShapedQuery(fact) => {
                if fact
                    .cursor_map
                    .valid_for(self.query.text(), self.query.revision())
                {
                    self.cursor_map = Some(fact.cursor_map);
                }
                LauncherOutput::none()
            }
            LauncherInput::PasteCompleted(text) => {
                if text.is_some_and(|text| self.query.insert(&text)) {
                    self.reset_app_selection();
                    self.update_hovered_app();
                    LauncherOutput::redraw()
                } else {
                    LauncherOutput::none()
                }
            }
            LauncherInput::ClipboardWriteCompleted { cut, succeeded } => {
                if cut && succeeded && self.query.apply(EditAction::Delete { by_word: false }) {
                    self.reset_app_selection();
                    self.update_hovered_app();
                    LauncherOutput::redraw()
                } else {
                    LauncherOutput::none()
                }
            }
            LauncherInput::LaunchCompleted { succeeded } => {
                if succeeded {
                    LauncherOutput {
                        effect: OverlayEffect::Dismiss,
                        intent: None,
                    }
                } else {
                    LauncherOutput::none()
                }
            }
        }
    }

    fn pointer_pressed(
        &mut self,
        time_millis: u32,
        text_boundary: Option<usize>,
    ) -> LauncherOutput {
        let panel = Panel::launcher();
        let input = panel.search_input(self.width, self.height);
        if !panel.contains(self.width, self.height, self.pointer_x, self.pointer_y) {
            self.previous_pointer_click = None;
            return LauncherOutput {
                effect: OverlayEffect::Dismiss,
                intent: None,
            };
        }
        if !input
            .bounds
            .contains(self.pointer_x as f32, self.pointer_y as f32)
        {
            let selected = self.app_grid().hit(
                self.pointer_x as f32,
                self.pointer_y as f32,
                self.visible_apps().len(),
            );
            self.previous_pointer_click = None;
            return selected.map_or_else(LauncherOutput::none, |index| {
                self.selected_app = index;
                self.launch_selected()
            });
        }
        let Some(boundary) = text_boundary else {
            return LauncherOutput::none();
        };
        self.pointer_drag_active = true;
        let count = next_click_count(
            self.previous_pointer_click,
            time_millis,
            self.pointer_x,
            self.pointer_y,
        );
        self.previous_pointer_click = Some(PointerClick {
            time_millis,
            x: self.pointer_x,
            y: self.pointer_y,
            count,
        });
        let changed = match count {
            1 => self.query.place_caret(boundary),
            2 => {
                self.pointer_drag_active = false;
                self.query
                    .select_word_at_with_cursor_map(boundary, self.cursor_map.as_ref())
            }
            3 => {
                self.pointer_drag_active = false;
                self.query.apply(EditAction::SelectAll)
            }
            _ => unreachable!(),
        };
        changed
            .then(LauncherOutput::redraw)
            .unwrap_or_else(LauncherOutput::none)
    }

    fn key(&mut self, input: KeyInput) -> LauncherOutput {
        match input {
            KeyInput::Text(text) | KeyInput::ComposedText(text) => {
                if self.query.insert(&text) {
                    self.reset_app_selection();
                    self.update_hovered_app();
                    LauncherOutput::redraw()
                } else {
                    LauncherOutput::none()
                }
            }
            KeyInput::Action(action) => self.key_action(action),
        }
    }

    fn key_action(&mut self, action: KeyAction) -> LauncherOutput {
        let changed = match action {
            KeyAction::Dismiss => {
                return LauncherOutput {
                    effect: OverlayEffect::Dismiss,
                    intent: None,
                };
            }
            KeyAction::Tab | KeyAction::Backtab => false,
            KeyAction::Backspace { by_word } => self
                .query
                .apply_with_cursor_map(EditAction::Backspace { by_word }, self.cursor_map.as_ref()),
            KeyAction::Delete { by_word } => self
                .query
                .apply_with_cursor_map(EditAction::Delete { by_word }, self.cursor_map.as_ref()),
            KeyAction::Left { extend, by_word } => {
                self.query.apply_with_cursor_map(
                    EditAction::MoveLeft { extend, by_word },
                    self.cursor_map.as_ref(),
                ) || self.move_selected(GridDirection::Left)
            }
            KeyAction::Right { extend, by_word } => {
                self.query.apply_with_cursor_map(
                    EditAction::MoveRight { extend, by_word },
                    self.cursor_map.as_ref(),
                ) || self.move_selected(GridDirection::Right)
            }
            KeyAction::Up => self.move_selected(GridDirection::Up),
            KeyAction::Down => self.move_selected(GridDirection::Down),
            KeyAction::Home { extend } => self.query.apply(EditAction::Home { extend }),
            KeyAction::End { extend } => self.query.apply(EditAction::End { extend }),
            KeyAction::SelectAll => self.query.apply(EditAction::SelectAll),
            KeyAction::Copy | KeyAction::Cut => {
                let Some(text) = self.query.selected_text().map(str::to_owned) else {
                    return LauncherOutput::none();
                };
                return LauncherOutput {
                    effect: OverlayEffect::None,
                    intent: Some(LauncherIntent::WriteClipboard {
                        text,
                        cut: matches!(action, KeyAction::Cut),
                    }),
                };
            }
            KeyAction::Paste => {
                return LauncherOutput {
                    effect: OverlayEffect::None,
                    intent: Some(LauncherIntent::ReadClipboard),
                };
            }
            KeyAction::Activate => return self.launch_selected(),
        };
        if changed {
            if matches!(
                action,
                KeyAction::Backspace { .. } | KeyAction::Delete { .. }
            ) {
                self.reset_app_selection();
            }
            self.update_hovered_app();
            LauncherOutput::redraw()
        } else {
            LauncherOutput::none()
        }
    }

    fn launch_selected(&self) -> LauncherOutput {
        let app = self.visible_apps().get(self.selected_app).cloned().cloned();
        LauncherOutput {
            effect: OverlayEffect::None,
            intent: app.map(LauncherIntent::LaunchDesktopEntry),
        }
    }

    fn app_grid(&self) -> AppGrid {
        Panel::launcher().app_grid(self.width, self.height, self.app_scroll_rows)
    }

    fn visible_apps(&self) -> Vec<&AppEntry> {
        self.apps
            .iter()
            .filter(|app| app.matches(self.query.text()))
            .collect()
    }

    fn update_hovered_app(&mut self) -> bool {
        let hovered = self.app_grid().hit(
            self.pointer_x as f32,
            self.pointer_y as f32,
            self.visible_apps().len(),
        );
        if hovered == self.hovered_app {
            false
        } else {
            self.hovered_app = hovered;
            true
        }
    }

    fn reset_app_selection(&mut self) {
        self.selected_app = 0;
        self.app_scroll_rows = 0;
    }

    fn move_selected(&mut self, direction: GridDirection) -> bool {
        let count = self.visible_apps().len();
        let Some(selected) =
            move_grid_selection(self.selected_app, count, self.app_grid().columns, direction)
        else {
            return false;
        };
        self.selected_app = selected;
        self.reveal_selected_app(count);
        true
    }

    fn reveal_selected_app(&mut self, count: usize) {
        let grid = self.app_grid();
        if count == 0 {
            self.app_scroll_rows = 0;
            return;
        }
        self.app_scroll_rows = self.app_scroll_rows.min(grid.max_scroll_rows(count));
        let selected_row = self.selected_app / grid.columns;
        if selected_row < self.app_scroll_rows {
            self.app_scroll_rows = selected_row;
        } else if selected_row >= self.app_scroll_rows.saturating_add(grid.visible_rows()) {
            self.app_scroll_rows = selected_row
                .saturating_add(1)
                .saturating_sub(grid.visible_rows())
                .min(grid.max_scroll_rows(count));
        }
    }

    fn apply_output(&mut self, output: LauncherOutput) -> OverlayEffect {
        let effect = output.effect;
        if let Some(intent) = output.intent {
            match intent {
                LauncherIntent::WriteClipboard { text, cut } => {
                    self.pending_clipboard = Some(OverlayClipboardIntent::Write { text, cut });
                }
                LauncherIntent::ReadClipboard => {
                    self.pending_clipboard = Some(OverlayClipboardIntent::Read)
                }
                LauncherIntent::LaunchDesktopEntry(entry) => {
                    let succeeded =
                        crate::features::launcher::desktop_activation::launch(&entry).is_ok();
                    let output = self.handle(LauncherInput::LaunchCompleted { succeeded });
                    return self.apply_output(output);
                }
            }
        }
        effect
    }

    fn pointer_text_boundary(&self, pointer_x: i32) -> Option<usize> {
        let input = Panel::launcher().search_input(self.width, self.height);
        if !input
            .bounds
            .contains(pointer_x as f32, self.pointer_y as f32)
        {
            return None;
        }
        if self.query.text().is_empty() {
            return Some(0);
        }
        self.cursor_map
            .as_ref()
            .filter(|map| map.valid_for(self.query.text(), self.query.revision()))
            .and_then(|map| {
                let viewport = self.view().search_viewport()?;
                let scroll = (map.caret_x(self.query.cursor()).unwrap_or(0.0) + 1.5
                    - viewport.clip_bounds.width)
                    .max(0.0);
                map.pointer_stop(pointer_x as f32 - viewport.clip_bounds.x + scroll)
            })
    }
}

impl OverlayFeature for LauncherFeature {
    fn resized(&mut self, width: i32, height: i32) {
        let _ = self.handle(LauncherInput::Resized { width, height });
    }

    fn panel_bounds(&self, width: i32, height: i32) -> Rect {
        Panel::launcher().bounds(width, height)
    }

    fn hovered_cursor(&self) -> Option<PointerCursor> {
        if self.hovered_app.is_some() {
            return Some(PointerCursor::Pointer);
        }
        Panel::launcher()
            .search_input(self.width, self.height)
            .bounds
            .contains(self.pointer_x as f32, self.pointer_y as f32)
            .then_some(PointerCursor::Text)
    }

    fn handle_input(&mut self, event: SessionInputEvent) -> OverlayEffect {
        let output = match event {
            SessionInputEvent::PointerMoved { x, y } => self.handle(LauncherInput::PointerMoved {
                x,
                y,
                text_boundary: self.pointer_text_boundary(x),
            }),
            SessionInputEvent::PointerLeft => {
                self.clear_pointer_interaction();
                LauncherOutput::redraw()
            }
            SessionInputEvent::PointerPressed { time_millis, x, .. } => {
                self.handle(LauncherInput::PointerPressed {
                    time_millis,
                    text_boundary: self.pointer_text_boundary(x),
                })
            }
            SessionInputEvent::PointerReleased { .. } => {
                self.handle(LauncherInput::PointerReleased)
            }
            SessionInputEvent::PointerScrolled { rows } => {
                self.handle(LauncherInput::PointerScroll { rows })
            }
            SessionInputEvent::Key { input, .. } => self.handle(LauncherInput::Key(input)),
            SessionInputEvent::CaretVisibilityChanged
            | SessionInputEvent::KeyboardFocused { .. }
            | SessionInputEvent::KeyboardUnfocused => LauncherOutput::redraw(),
        };
        self.apply_output(output)
    }

    fn text_cursor_map_feedback(&mut self, feedback: TextCursorMapFeedback) {
        let _ = self.handle(LauncherInput::ShapedQuery(ShapedQueryFact::from_session(
            feedback,
        )));
    }

    fn text_line_metrics_feedback(&mut self, feedback: TextLineMetricsFeedback) {
        self.search_line_metrics = feedback.metrics.is_valid().then_some(feedback.metrics);
    }

    fn scene(&self, _: i32, _: i32, caret_visible: bool) -> OverlayScene {
        super::scene::scene(self.view(), caret_visible)
    }

    fn take_clipboard_intent(&mut self) -> Option<OverlayClipboardIntent> {
        self.pending_clipboard.take()
    }

    fn clipboard_completed(&mut self, completion: OverlayClipboardCompletion) -> OverlayEffect {
        let output = match completion {
            OverlayClipboardCompletion::Write { cut, succeeded } => {
                self.handle(LauncherInput::ClipboardWriteCompleted { cut, succeeded })
            }
            OverlayClipboardCompletion::Read(text) => {
                self.handle(LauncherInput::PasteCompleted(text))
            }
        };
        self.apply_output(output)
    }
}

#[derive(Clone, Copy)]
enum GridDirection {
    Left,
    Right,
    Up,
    Down,
}

fn move_grid_selection(
    selected: usize,
    count: usize,
    columns: usize,
    direction: GridDirection,
) -> Option<usize> {
    if selected >= count || columns == 0 {
        return None;
    }
    match direction {
        GridDirection::Left if selected > 0 => Some(selected - 1),
        GridDirection::Right if selected + 1 < count => Some(selected + 1),
        GridDirection::Up if selected >= columns => Some(selected - columns),
        GridDirection::Down if selected + columns < count => Some(selected + columns),
        GridDirection::Up => (selected > 0).then_some(0),
        GridDirection::Down => (selected + 1 < count).then_some(count - 1),
        _ => None,
    }
}

fn next_click_count(previous: Option<PointerClick>, time_millis: u32, x: i32, y: i32) -> u8 {
    let Some(previous) = previous else {
        return 1;
    };
    let nearby = time_millis.wrapping_sub(previous.time_millis) <= DOUBLE_CLICK_INTERVAL_MILLIS
        && x.saturating_sub(previous.x).unsigned_abs() <= DOUBLE_CLICK_DISTANCE as u32
        && y.saturating_sub(previous.y).unsigned_abs() <= DOUBLE_CLICK_DISTANCE as u32;
    if nearby && previous.count < 3 {
        previous.count + 1
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::ui::CursorStop;
    use std::path::PathBuf;

    fn app() -> AppEntry {
        AppEntry {
            comment: String::new(),
            id: "org.example.Terminal.desktop".into(),
            name: "Terminal".into(),
            generic_name: String::new(),
            exec: Some(vec!["terminal".into()]),
            terminal: false,
            dbus_activatable: false,
            icon: None,
            working_dir: None,
            desktop_path: PathBuf::from("terminal.desktop"),
            keywords: String::new(),
        }
    }

    #[test]
    fn escape_dismisses_without_an_intent() {
        let mut feature = LauncherFeature::new(Vec::new());
        let output = feature.handle(LauncherInput::Key(KeyInput::Action(KeyAction::Dismiss)));
        assert_eq!(output.effect, OverlayEffect::Dismiss);
        assert!(output.intent.is_none());
    }

    #[test]
    fn paste_completion_filters_and_redraws() {
        let mut feature = LauncherFeature::new(Vec::new());
        let output = feature.handle(LauncherInput::PasteCompleted(Some("terminal".into())));
        assert_eq!(output.effect, OverlayEffect::Redraw);
        assert_eq!(feature.view().query.text(), "terminal");
    }

    #[test]
    fn successful_cut_completion_deletes_only_after_the_adapter_accepts_it() {
        let mut feature = LauncherFeature::new(Vec::new());
        feature.handle(LauncherInput::Key(KeyInput::Text("term".into())));
        feature.handle(LauncherInput::Key(KeyInput::Action(KeyAction::SelectAll)));
        let output = feature.handle(LauncherInput::ClipboardWriteCompleted {
            cut: true,
            succeeded: false,
        });
        assert_eq!(output.effect, OverlayEffect::None);
        assert_eq!(feature.view().query.text(), "term");
        let output = feature.handle(LauncherInput::ClipboardWriteCompleted {
            cut: true,
            succeeded: true,
        });
        assert_eq!(output.effect, OverlayEffect::Redraw);
        assert!(feature.view().query.text().is_empty());
    }

    #[test]
    fn clipboard_requests_are_consumed_by_the_overlay_session_contract() {
        let mut feature = LauncherFeature::new(Vec::new());
        feature.handle(LauncherInput::Key(KeyInput::Text("term".into())));
        feature.handle(LauncherInput::Key(KeyInput::Action(KeyAction::SelectAll)));

        let effect = OverlayFeature::handle_input(
            &mut feature,
            SessionInputEvent::Key {
                serial: 7,
                input: KeyInput::Action(KeyAction::Cut),
                reset_caret: false,
            },
        );

        assert_eq!(effect, OverlayEffect::None);
        assert!(matches!(
            feature.take_clipboard_intent(),
            Some(OverlayClipboardIntent::Write { cut: true, .. })
        ));
        assert_eq!(
            OverlayFeature::clipboard_completed(
                &mut feature,
                OverlayClipboardCompletion::Write {
                    cut: true,
                    succeeded: true,
                },
            ),
            OverlayEffect::Redraw
        );
        assert!(feature.view().query.text().is_empty());
    }

    #[test]
    fn activation_dismisses_only_after_a_successful_completion() {
        let mut feature = LauncherFeature::new(vec![app()]);
        let output = feature.handle(LauncherInput::Key(KeyInput::Action(KeyAction::Activate)));
        assert!(matches!(
            output.intent,
            Some(LauncherIntent::LaunchDesktopEntry(_))
        ));
        assert_eq!(
            feature
                .handle(LauncherInput::LaunchCompleted { succeeded: false })
                .effect,
            OverlayEffect::None
        );
        assert_eq!(
            feature
                .handle(LauncherInput::LaunchCompleted { succeeded: true })
                .effect,
            OverlayEffect::Dismiss
        );
    }

    #[test]
    fn outside_pointer_press_dismisses_the_defensive_guard() {
        // In production a press out here never reaches this function at all: the session
        // restricts the surface's input region to `panel_bounds`, so the compositor delivers
        // the click to whatever is underneath instead. This exercises the guard directly, as a
        // defensive invariant, not as a claim about how a real outside click is dismissed.
        let mut feature = LauncherFeature::new(Vec::new());
        feature.handle(LauncherInput::Resized {
            width: 1280,
            height: 720,
        });
        feature.handle(LauncherInput::PointerMoved {
            x: 0,
            y: 0,
            text_boundary: None,
        });
        assert_eq!(
            feature
                .handle(LauncherInput::PointerPressed {
                    time_millis: 1,
                    text_boundary: None,
                })
                .effect,
            OverlayEffect::Dismiss
        );
    }

    #[test]
    fn panel_bounds_matches_the_rect_hit_testing_already_uses() {
        let feature = LauncherFeature::new(Vec::new());

        assert_eq!(
            feature.panel_bounds(1280, 720),
            Panel::launcher().bounds(1280, 720)
        );
    }

    #[test]
    fn vertical_keyboard_movement_uses_the_adaptive_column_stride() {
        let mut feature = LauncherFeature::new(vec![app(); 6]);
        feature.handle(LauncherInput::Resized {
            width: 384,
            height: 720,
        });

        feature.handle(LauncherInput::Key(KeyInput::Action(KeyAction::Down)));

        assert_eq!(feature.selected_app, 2);
        assert_eq!(feature.app_grid().columns, 2);
    }

    #[test]
    fn selected_card_remains_visible_after_output_reflow() {
        let mut feature = LauncherFeature::new(vec![app(); 16]);
        feature.handle(LauncherInput::Resized {
            width: 1280,
            height: 720,
        });
        for _ in 0..3 {
            feature.handle(LauncherInput::Key(KeyInput::Action(KeyAction::Down)));
        }
        assert_eq!(feature.selected_app, 12);

        feature.handle(LauncherInput::Resized {
            width: 384,
            height: 444,
        });

        let grid = feature.app_grid();
        assert_eq!((grid.columns, grid.visible_rows()), (2, 2));
        assert!(grid.visible_range(16).contains(&feature.selected_app));
        assert_eq!(feature.app_scroll_rows, 5);
    }

    #[test]
    fn hovering_the_search_field_shows_the_text_cursor() {
        let mut feature = LauncherFeature::new(Vec::new());
        feature.handle(LauncherInput::Resized {
            width: 1280,
            height: 720,
        });
        assert_eq!(feature.hovered_cursor(), None);

        let search = Panel::launcher().search_input(1280, 720).bounds;
        feature.handle(LauncherInput::PointerMoved {
            x: search.x as i32 + 1,
            y: search.y as i32 + 1,
            text_boundary: None,
        });
        assert_eq!(feature.hovered_cursor(), Some(PointerCursor::Text));

        // Empty space outside every control shows no cursor override at all.
        feature.handle(LauncherInput::PointerMoved {
            x: 0,
            y: 0,
            text_boundary: None,
        });
        assert_eq!(feature.hovered_cursor(), None);
    }

    fn map(feature: &LauncherFeature, stops: Vec<CursorStop>) -> TextCursorMap {
        TextCursorMap::from_shaped(
            feature.query.revision(),
            feature.query.text().len(),
            stops,
            vec![0, feature.query.text().len()],
            None,
            Vec::new(),
        )
    }

    fn supply_search_line_metrics(feature: &mut LauncherFeature) {
        feature.text_line_metrics_feedback(TextLineMetricsFeedback {
            metrics: LineMetrics {
                ascender: 15.0,
                descender: -4.0,
                line_height: 19.0,
            },
        });
    }

    #[test]
    fn rejects_stale_shaped_cursor_maps() {
        let mut feature = LauncherFeature::new(Vec::new());
        feature.handle(LauncherInput::Key(KeyInput::Text("term".into())));
        let stale = map(&feature, vec![]);
        feature.handle(LauncherInput::Key(KeyInput::Text("inal".into())));
        feature.handle(LauncherInput::ShapedQuery(ShapedQueryFact {
            cursor_map: stale,
        }));
        assert!(feature.view().cursor_map.is_none());
    }

    #[test]
    fn pointer_uses_the_shaped_cursor_stops() {
        let mut feature = LauncherFeature::new(Vec::new());
        feature.handle(LauncherInput::Resized {
            width: 1280,
            height: 720,
        });
        supply_search_line_metrics(&mut feature);
        feature.handle(LauncherInput::Key(KeyInput::Text("abc".into())));
        feature.handle(LauncherInput::ShapedQuery(ShapedQueryFact {
            cursor_map: map(
                &feature,
                vec![
                    CursorStop {
                        byte: 0,
                        strong_x: 0.0,
                        visual_left: 0,
                        visual_right: 1,
                    },
                    CursorStop {
                        byte: 1,
                        strong_x: 80.0,
                        visual_left: 0,
                        visual_right: 2,
                    },
                    CursorStop {
                        byte: 2,
                        strong_x: 100.0,
                        visual_left: 1,
                        visual_right: 3,
                    },
                    CursorStop {
                        byte: 3,
                        strong_x: 120.0,
                        visual_left: 2,
                        visual_right: 3,
                    },
                ],
            ),
        }));
        let input = Panel::launcher().search_input(1280, 720);
        let viewport = feature.view().search_viewport().unwrap();
        feature.pointer_y = input.bounds.y as i32 + 1;
        assert_eq!(
            feature.pointer_text_boundary(viewport.clip_bounds.x as i32 + 95),
            Some(2)
        );
    }
}
