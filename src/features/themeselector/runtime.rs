//! The theme chooser as an overlay feature.

use super::scene::{self, Layout, Variant, View};
use crate::platform::preferences;
use crate::platform::xkb::{KeyAction, KeyInput};
use crate::runtime::overlay::editor;
use crate::runtime::overlay::{
    OverlayClipboardCompletion, OverlayClipboardIntent, OverlayEffect, OverlayFeature,
    OverlayScene, OverlaySession, PointerButton, PointerCursor, SessionInputEvent,
    TextCursorMapFeedback, TextLineMetricsFeedback,
};
use crate::shared::ui::{LineMetrics, Rect, TextCursorMap, TextInput};
use crate::theme::{Catalogue, CatalogueTheme, Theme};

pub(crate) struct ThemeSelectorFeature {
    /// Every theme, in declaration order. The filter narrows what is shown without losing what
    /// exists, so switching views never has to re-read anything.
    all: Vec<CatalogueTheme>,
    /// What the current filter admits, which is what the grid draws and what a press indexes.
    themes: Vec<CatalogueTheme>,
    /// Which variants the chips admit. Empty means every one of them.
    variants: Vec<Variant>,
    /// What has been typed. Narrows by name alongside the chips rather than instead of them.
    query: TextInput,
    search_line_metrics: Option<LineMetrics>,
    /// What the pointer is doing to the search field: placing a caret, taking a word, dragging
    /// across a phrase. The same gestures the launcher's field answers, because it is the same
    /// field.
    pointer_edit: editor::EditorPointer,
    search_cursor_map: Option<TextCursorMap>,
    /// The theme in force when the chooser opened, marked so you can see where you started even
    /// after arrowing away from it.
    applied: CatalogueTheme,
    selected: usize,
    hovered: Option<usize>,
    hovered_chip: Option<usize>,
    /// The first row of the grid on screen. The chooser holds more themes than fit, and without
    /// this the ones past the second row could be selected but never seen.
    scroll: usize,
    /// What the shell currently looks like. Updated the moment a card is chosen, so the chooser
    /// repaints itself in the theme being picked before it closes — the change is visible where
    /// it was made, not only after everything else redraws.
    current: Theme,
    width: i32,
    height: i32,
    /// Where the pointer last was, kept for the cursor shape: the search field is not a hover
    /// state anything else tracks, and the beam has to know whether the pointer sits in it.
    pointer: (f32, f32),
    pending_clipboard: Option<OverlayClipboardIntent>,
    focus: FocusArea,
    language: crate::shared::i18n::Language,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusArea {
    Field,
    Grid,
}

impl Default for ThemeSelectorFeature {
    fn default() -> Self {
        Self::showing(
            &preferences::catalogue(),
            preferences::theme_key().as_deref(),
        )
    }
}

impl ThemeSelectorFeature {
    /// The chooser opened on one named theme of one catalogue.
    ///
    /// Reading the choice and building the panel are separate because what this panel opens on
    /// *is* the choice: `selected` is the applied theme's place in the list, so a test that says
    /// nothing about which theme is in force is really asserting the developer's own. Naming it
    /// here is what keeps the answer the same on every machine.
    fn showing(catalogue: &Catalogue, stored: Option<&str>) -> Self {
        let applied = catalogue.resolve(stored).clone();
        let themes = catalogue.themes().to_vec();
        Self {
            // Opens on whatever is in force, so the first arrow key moves from where you are
            // rather than from the top of the list.
            selected: themes
                .iter()
                .position(|theme| theme.key() == applied.key())
                .unwrap_or(0),
            current: applied.theme(),
            applied,
            all: themes.clone(),
            themes,
            variants: Vec::new(),
            query: TextInput::default(),
            search_line_metrics: None,
            pointer_edit: editor::EditorPointer::default(),
            search_cursor_map: None,
            hovered: None,
            hovered_chip: None,
            scroll: 0,
            width: 0,
            height: 0,
            pointer: (-1.0, -1.0),
            pending_clipboard: None,
            focus: FocusArea::Field,
            language: crate::shared::i18n::Language::En,
        }
    }

    fn layout(&self) -> Layout {
        if self.width > 0 && self.height > 0 {
            Layout::centered(self.width, self.height)
        } else {
            Layout::centered(1920, 1080)
        }
    }

    /// Narrows the grid, keeping the selection on the same theme when that theme survives the
    /// change — switching views should not silently move what you were about to pick.
    fn toggle_variant(&mut self, variant: Variant) -> OverlayEffect {
        if let Some(at) = self.variants.iter().position(|held| *held == variant) {
            self.variants.remove(at);
        } else {
            self.variants.push(variant);
        }
        self.refilter();
        OverlayEffect::Redraw
    }

    /// Rebuilds the shown set from the chips and the query together, keeping the selection on the
    /// same theme when that theme survives — narrowing must not silently move what you were about
    /// to pick.
    fn refilter(&mut self) {
        let previous = self
            .themes
            .get(self.selected)
            .map(|theme| theme.key().to_owned());
        let needle = self.query.text().trim().to_lowercase();
        let variants = self.variants.clone();
        self.themes = self
            .all
            .iter()
            .filter(|theme| scene::admits(&variants, theme))
            .filter(|theme| needle.is_empty() || theme.label().to_lowercase().contains(&needle))
            .cloned()
            .collect();
        self.selected = previous
            .and_then(|previous| self.themes.iter().position(|theme| theme.key() == previous))
            .unwrap_or(0);
        let window = self.layout().window;
        self.scroll = window
            .reveal(0, self.selected)
            .min(window.max_scroll(self.themes.len()));
        self.hovered = None;
    }

    fn type_into_query(&mut self, text: &str) -> OverlayEffect {
        if !self.query.insert(text) {
            return OverlayEffect::None;
        }
        self.refilter();
        OverlayEffect::Redraw
    }

    /// One key, given to the field first and to the grid when the field had no use for it.
    ///
    /// Walking off the end of the text is how the arrows reach the grid — one rule, rather than
    /// a condition each panel spells out slightly differently.
    fn edit_with_key(&mut self, input: &KeyInput) -> OverlayEffect {
        let revision = self.query.revision();
        let outcome = editor::edit(
            &mut self.query,
            self.search_cursor_map.as_ref(),
            input,
            editor::EditPolicy::FULL,
        );
        match outcome {
            editor::EditOutcome::Edited => {
                if self.query.revision() != revision {
                    self.refilter();
                }
                OverlayEffect::Redraw
            }
            editor::EditOutcome::Took => OverlayEffect::None,
            editor::EditOutcome::Copy { text, cut } => {
                self.pending_clipboard = Some(OverlayClipboardIntent::Write { text, cut });
                OverlayEffect::None
            }
            editor::EditOutcome::Paste => {
                self.pending_clipboard = Some(OverlayClipboardIntent::Read);
                OverlayEffect::None
            }
            // The field had nothing to do with it, so the grid may.
            editor::EditOutcome::Passed => match input {
                KeyInput::Action(KeyAction::Left { .. }) => self.move_selection(-1),
                KeyInput::Action(KeyAction::Right { .. }) => self.move_selection(1),
                _ => OverlayEffect::None,
            },
        }
    }

    fn close(&mut self) -> OverlayEffect {
        self.query.clear();
        self.pending_clipboard = None;
        OverlayEffect::Dismiss
    }

    /// Adopts a choice without persisting it: the selection moves and the chooser repaints in
    /// the palette being picked.
    ///
    /// Split from [`Self::choose`] so the decision can be exercised without writing to the user's
    /// real configuration directory. A unit test that persisted would change the machine it ran
    /// on, which is not something a test gets to do.
    fn select(&mut self, index: usize) -> Option<CatalogueTheme> {
        let theme = self.themes.get(index).cloned()?;
        self.selected = index;
        self.current = theme.theme();
        Some(theme)
    }

    /// Adopts a choice, remembers it, and finishes.
    fn choose(&mut self, index: usize) -> OverlayEffect {
        let language = self.language;
        self.choose_with(index, |theme| {
            report_apply_result(preferences::apply_theme(theme), |error| {
                crate::platform::error_notification::notify(
                    crate::shared::i18n::tr(language, "Theme selector"),
                    error,
                );
            });
        })
    }

    /// The persistence-free half of [`Self::choose`], so a test can exercise the decision
    /// without writing to the machine it runs on.
    fn choose_with(
        &mut self,
        index: usize,
        persist: impl FnOnce(&CatalogueTheme),
    ) -> OverlayEffect {
        let Some(theme) = self.select(index) else {
            return OverlayEffect::None;
        };
        persist(&theme);
        self.query.clear();
        self.pending_clipboard = None;
        // Applying is the chooser's whole job, so doing it also finishes it — staying open
        // would ask the user to say "yes, that one" twice.
        OverlayEffect::Dismiss
    }

    fn move_selection(&mut self, delta: i32) -> OverlayEffect {
        let last = self.themes.len().saturating_sub(1) as i32;
        let next = (self.selected as i32 + delta).clamp(0, last) as usize;
        if next == self.selected {
            return OverlayEffect::None;
        }
        self.selected = next;
        // Moving the selection drags the grid only as far as it must, so a theme picked with the
        // keyboard is always on screen without the whole grid lurching to put it there.
        self.scroll = self.layout().window.reveal(self.scroll, next);
        OverlayEffect::Redraw
    }

    fn move_vertical_selection(&mut self, delta: i32) -> OverlayEffect {
        let focus_changed = self.focus != FocusArea::Grid;
        self.focus = FocusArea::Grid;
        match self.move_selection(delta) {
            OverlayEffect::None if focus_changed => OverlayEffect::Redraw,
            effect => effect,
        }
    }

    /// Scrolls the grid, clamped to what there is left to show.
    fn set_scroll(&mut self, scroll: usize) -> OverlayEffect {
        let scroll = self.layout().window.clamp_scroll(scroll, self.themes.len());
        if self.scroll == scroll {
            return OverlayEffect::None;
        }
        self.scroll = scroll;
        OverlayEffect::Redraw
    }
}

fn report_apply_result(result: Result<(), String>, report: impl FnOnce(&str)) {
    if let Err(error) = result {
        report(&error);
    }
}

impl ThemeSelectorFeature {
    /// Which offset in the query a pointer here lands on, or nothing when it is not in the field.
    fn text_boundary(&self, x: i32, y: i32) -> Option<usize> {
        let layout = self.layout();
        let metrics = self.search_line_metrics?;
        editor::text_boundary(
            layout.search_field(),
            layout
                .search_input(self.focus == FocusArea::Field)
                .viewport(metrics),
            &self.query,
            self.search_cursor_map.as_ref(),
            (x, y),
        )
    }
}

impl OverlayFeature for ThemeSelectorFeature {
    fn take_clipboard_intent(&mut self) -> Option<OverlayClipboardIntent> {
        self.pending_clipboard.take()
    }

    fn clipboard_completed(&mut self, completion: OverlayClipboardCompletion) -> OverlayEffect {
        match completion {
            OverlayClipboardCompletion::Write {
                cut: true,
                succeeded: true,
            } => self.edit_with_key(&KeyInput::Action(KeyAction::Delete { by_word: false })),
            OverlayClipboardCompletion::Read(Some(text)) => self.type_into_query(&text),
            _ => OverlayEffect::None,
        }
    }

    fn resized(&mut self, width: i32, height: i32) {
        self.width = width;
        self.height = height;
        let window = self.layout().window;
        self.scroll = window
            .reveal(
                window.clamp_scroll(self.scroll, self.themes.len()),
                self.selected,
            )
            .min(window.max_scroll(self.themes.len()));
    }

    fn panel_bounds(&self, width: i32, height: i32) -> Rect {
        Layout::centered(width, height).panel
    }

    fn hovered_cursor(&self) -> Option<PointerCursor> {
        // Every clickable thing shows the pointer — a chip is as pressable as a card — and the
        // search field alone shows the beam, because it is the one place a press edits text.
        if self.hovered.is_some() || self.hovered_chip.is_some() {
            return Some(PointerCursor::Pointer);
        }
        self.layout()
            .search_field()
            .contains(self.pointer.0, self.pointer.1)
            .then_some(PointerCursor::Text)
    }

    fn handle_input(&mut self, event: SessionInputEvent) -> OverlayEffect {
        match event {
            SessionInputEvent::Key { input, .. } => match input {
                KeyInput::Action(KeyAction::Dismiss) => self.close(),
                KeyInput::Action(KeyAction::Tab | KeyAction::Backtab) => {
                    self.focus = match self.focus {
                        FocusArea::Field => FocusArea::Grid,
                        FocusArea::Grid => FocusArea::Field,
                    };
                    OverlayEffect::Redraw
                }
                KeyInput::Text(text) | KeyInput::ComposedText(text)
                    if self.focus == FocusArea::Grid && text == " " =>
                {
                    self.choose(self.selected)
                }
                KeyInput::Text(_) | KeyInput::ComposedText(_) if self.focus == FocusArea::Grid => {
                    OverlayEffect::None
                }
                KeyInput::Action(KeyAction::Left { .. }) if self.focus == FocusArea::Grid => {
                    self.move_selection(-1)
                }
                KeyInput::Action(KeyAction::Right { .. }) if self.focus == FocusArea::Grid => {
                    self.move_selection(1)
                }
                KeyInput::Action(KeyAction::Up) => {
                    self.move_vertical_selection(-(self.layout().window.columns as i32))
                }
                KeyInput::Action(KeyAction::Down) => {
                    self.move_vertical_selection(self.layout().window.columns as i32)
                }
                KeyInput::Action(KeyAction::Activate) => self.choose(self.selected),
                input if self.focus == FocusArea::Field => self.edit_with_key(&input),
                _ => OverlayEffect::None,
            },
            SessionInputEvent::PointerMoved { x, y } => {
                self.pointer = (x as f32, y as f32);
                let boundary = self.text_boundary(x, y);
                if self.pointer_edit.moved(&mut self.query, boundary) {
                    return OverlayEffect::Redraw;
                }
                let layout = self.layout();
                let chip = layout.filter_at(x as f32, y as f32);
                // The header sits above the grid, so a chip and a card can never both be under
                // the pointer; whichever answered, the other is cleared rather than left lit.
                let hovered = if chip.is_some() {
                    None
                } else {
                    layout.card_at(x as f32, y as f32, self.themes.len(), self.scroll)
                };
                if self.hovered == hovered && self.hovered_chip == chip {
                    return OverlayEffect::None;
                }
                self.hovered = hovered;
                self.hovered_chip = chip;
                OverlayEffect::Redraw
            }
            // A press in the field is a text gesture; anywhere else it is not, and the release
            // is what chooses a theme. Kept apart so a press that started in the field cannot
            // pick whatever card the pointer happened to end up over.
            SessionInputEvent::PointerPressed {
                x,
                y,
                time_millis,
                button: PointerButton::Left,
                ..
            } => match self.text_boundary(x, y) {
                Some(at) => {
                    let focus_changed = self.focus != FocusArea::Field;
                    self.focus = FocusArea::Field;
                    let cursor_map = self.search_cursor_map.take();
                    let changed = self.pointer_edit.pressed(
                        &mut self.query,
                        cursor_map.as_ref(),
                        at,
                        time_millis,
                        x,
                        y,
                    );
                    self.search_cursor_map = cursor_map;
                    if changed || focus_changed {
                        OverlayEffect::Redraw
                    } else {
                        OverlayEffect::None
                    }
                }
                None => {
                    self.pointer_edit.cancel();
                    OverlayEffect::None
                }
            },
            SessionInputEvent::PointerReleased {
                x,
                y,
                button: PointerButton::Left,
                ..
            } => {
                self.pointer_edit.released();
                let layout = self.layout();
                // Chips are checked first. They sit in the header, where no card ever does, so
                // the order only starts to matter if the header ever grows into the grid.
                if let Some(chip) = layout.filter_at(x as f32, y as f32) {
                    return self.toggle_variant(Variant::ALL[chip]);
                }
                match layout.card_at(x as f32, y as f32, self.themes.len(), self.scroll) {
                    Some(index) => {
                        self.focus = FocusArea::Grid;
                        self.choose(index)
                    }
                    None => OverlayEffect::None,
                }
            }
            SessionInputEvent::PointerScrolled { rows } if rows != 0 => {
                self.set_scroll(self.scroll.saturating_add_signed(rows as isize))
            }
            SessionInputEvent::PointerLeft => {
                self.pointer = (-1.0, -1.0);
                if self.hovered.take().is_none() && self.hovered_chip.take().is_none() {
                    return OverlayEffect::None;
                }
                self.hovered_chip = None;
                OverlayEffect::Redraw
            }
            _ => OverlayEffect::None,
        }
    }

    fn text_line_metrics_feedback(&mut self, feedback: TextLineMetricsFeedback) {
        self.search_line_metrics = Some(feedback.metrics);
    }

    fn text_cursor_map_feedback(&mut self, feedback: TextCursorMapFeedback) {
        self.search_cursor_map = Some(feedback.into_cursor_map());
    }

    fn scene(&self, width: i32, height: i32, caret_visible: bool) -> OverlayScene {
        scene::compose(View {
            themes: &self.themes,
            selected: self.selected,
            hovered: self.hovered,
            hovered_chip: self.hovered_chip,
            scroll: self.scroll,
            variants: &self.variants,
            applied: &self.applied,
            query: &self.query,
            line_metrics: self.search_line_metrics,
            cursor_map: self.search_cursor_map.as_ref(),
            caret_visible,
            current: &self.current,
            language: self.language,
            field_focused: self.focus == FocusArea::Field,
            width,
            height,
        })
    }
}

pub(crate) fn run(control: crate::platform::control::Server) -> Result<(), String> {
    let feature = ThemeSelectorFeature {
        language: preferences::session_config().language(),
        ..Default::default()
    };
    OverlaySession::with_control(feature, control).run()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The chooser opened on the built-in catalogue's first theme.
    ///
    /// Every assertion below about `selected` counts from where the grid opens, and where it
    /// opens is the theme in force — so the theme is named here rather than read from the
    /// machine, which would otherwise decide whether `selected` starts at 0 or at 12.
    fn chooser() -> ThemeSelectorFeature {
        ThemeSelectorFeature::showing(&Catalogue::built_in(), None)
    }

    fn sized() -> ThemeSelectorFeature {
        let mut feature = chooser();
        feature.resized(1920, 1080);
        feature
    }

    #[test]
    fn a_press_in_the_search_field_edits_it_and_picks_no_theme() {
        // The field and the grid share a panel. A press that landed in the field has to mean
        // "type here" and nothing else, or choosing where to fix a typo would apply a theme.
        let mut feature = sized();
        feature.query.insert("kana");
        let field = feature.layout().search_field();
        let effect = feature.handle_input(SessionInputEvent::PointerPressed {
            serial: 0,
            button: PointerButton::Left,
            time_millis: 0,
            x: (field.x + field.width * 0.5) as i32,
            y: (field.y + field.height * 0.5) as i32,
        });

        // Nothing was chosen: the panel is still open.
        assert_ne!(effect, OverlayEffect::Dismiss);
        assert_eq!(feature.query.text(), "kana");
    }

    #[test]
    fn the_cursor_states_what_a_press_would_do() {
        // The beam over the field, the pointer over anything that answers a press, and nothing
        // beside them — the same rule every surface in this shell that takes typing now keeps.
        let mut feature = sized();
        let layout = feature.layout();
        let field = layout.search_field();
        let mut at = |x: f32, y: f32| {
            feature.handle_input(SessionInputEvent::PointerMoved {
                x: x as i32,
                y: y as i32,
            });
            feature.hovered_cursor()
        };

        assert_eq!(
            at(field.x + field.width * 0.5, field.y + field.height * 0.5),
            Some(PointerCursor::Text)
        );
        let chip = layout.filter(0);
        assert_eq!(
            at(chip.x + chip.width * 0.5, chip.y + chip.height * 0.5),
            Some(PointerCursor::Pointer)
        );
        // And it reverts once the pointer is off the panel entirely.
        feature.handle_input(SessionInputEvent::PointerLeft);
        assert_eq!(feature.hovered_cursor(), None);
    }

    #[test]
    fn applying_finishes_the_chooser() {
        let mut feature = sized();
        let mut applied = Vec::new();

        // Applying and closing are one gesture; picking is the chooser's whole job.
        assert_eq!(
            feature.choose_with(0, |theme| applied.push(theme.key().to_owned())),
            OverlayEffect::Dismiss
        );
        assert_eq!(applied.len(), 1);
        // An index past the grid applies nothing and keeps the chooser open.
        let count = feature.themes.len();
        assert_eq!(
            feature.choose_with(count, |theme| applied.push(theme.key().to_owned())),
            OverlayEffect::None
        );
        assert_eq!(applied.len(), 1);
    }

    #[test]
    fn persistence_or_publication_failure_is_reported_once() {
        let mut reports = Vec::new();
        report_apply_result(Err("publication failed".into()), |error| {
            reports.push(error.to_owned());
        });

        assert_eq!(reports, ["publication failed"]);
    }

    #[test]
    fn home_and_end_move_the_caret_not_the_grid() {
        // The same field behaves the same way in every panel: the launcher's ends move its
        // caret, so this one's do too. The grid keeps Tab and the vertical arrows.
        let mut feature = sized();
        feature.handle_input(text("kana"));
        let grid_before = feature.selected;

        feature.handle_input(key(KeyAction::Home { extend: false }));
        assert_eq!(feature.query.cursor(), 0);
        feature.handle_input(key(KeyAction::End { extend: false }));
        assert_eq!(feature.query.cursor(), "kana".len());
        assert_eq!(feature.selected, grid_before);
    }

    #[test]
    fn a_space_is_text_because_theme_names_contain_them() {
        // "Rose Pine" cannot be typed into a field that spends the space on applying; the key
        // means the same thing here as in every other field.
        let mut feature = sized();
        feature.handle_input(text("rose"));
        let effect = feature.handle_input(text(" "));
        assert_ne!(effect, OverlayEffect::Dismiss);
        feature.handle_input(text("pine"));

        assert_eq!(feature.query.text(), "rose pine");
        assert!(
            feature
                .themes
                .iter()
                .any(|theme| theme.label() == "Rose Pine")
        );
    }

    #[test]
    fn tab_and_backtab_toggle_field_and_grid_focus() {
        let mut feature = sized();
        assert_eq!(feature.focus, FocusArea::Field);

        feature.handle_input(key(KeyAction::Tab));
        assert_eq!(feature.focus, FocusArea::Grid);
        feature.handle_input(key(KeyAction::Backtab));
        assert_eq!(feature.focus, FocusArea::Field);
    }

    #[test]
    fn pointer_focus_change_redraws_when_the_caret_does_not_move() {
        let mut feature = sized();
        feature.focus = FocusArea::Grid;
        let metrics = LineMetrics {
            ascender: 15.0,
            descender: -4.0,
            line_height: 19.0,
        };
        feature.search_line_metrics = Some(metrics);
        let viewport = feature.layout().search_input(false).viewport(metrics);

        let effect = feature.handle_input(SessionInputEvent::PointerPressed {
            serial: 0,
            button: PointerButton::Left,
            time_millis: 1,
            x: (viewport.clip_bounds.x + 1.0) as i32,
            y: (viewport.clip_bounds.y + 1.0) as i32,
        });

        assert_eq!(effect, OverlayEffect::Redraw);
        assert_eq!(feature.focus, FocusArea::Field);
        assert_eq!(feature.query.cursor(), 0);
    }

    #[test]
    fn vertical_arrow_from_the_field_uses_the_responsive_column_stride() {
        let mut feature = chooser();
        feature.resized(320, 240);
        let columns = feature.layout().window.columns;
        assert_eq!(feature.focus, FocusArea::Field);

        let effect = feature.handle_input(key(KeyAction::Down));

        assert_eq!(effect, OverlayEffect::Redraw);
        assert_eq!(feature.focus, FocusArea::Grid);
        assert_eq!(feature.selected, columns);
    }

    #[test]
    fn vertical_arrow_redraws_when_only_focus_changes_at_the_grid_edge() {
        let mut feature = sized();
        assert_eq!(feature.focus, FocusArea::Field);

        let effect = feature.handle_input(key(KeyAction::Up));

        assert_eq!(effect, OverlayEffect::Redraw);
        assert_eq!(feature.focus, FocusArea::Grid);
        assert_eq!(feature.selected, 0);
    }

    #[test]
    fn space_does_not_edit_the_query_while_the_grid_has_focus() {
        let mut feature = sized();
        feature.themes.clear();
        feature.focus = FocusArea::Grid;

        assert_eq!(feature.handle_input(text(" ")), OverlayEffect::None);
        assert!(feature.query.text().is_empty());
    }

    fn key(action: KeyAction) -> SessionInputEvent {
        SessionInputEvent::Key {
            serial: 0,
            input: KeyInput::Action(action),
            reset_caret: false,
        }
    }

    fn text(text: &str) -> SessionInputEvent {
        SessionInputEvent::Key {
            serial: 0,
            input: KeyInput::Text(text.to_owned()),
            reset_caret: false,
        }
    }

    #[test]
    fn caret_selection_and_utf8_edits_use_the_shared_editor() {
        let mut feature = sized();
        feature.handle_input(text("aé word"));

        feature.handle_input(key(KeyAction::Left {
            extend: false,
            by_word: true,
        }));
        assert_eq!(feature.query.cursor(), "aé ".len());
        feature.handle_input(key(KeyAction::Left {
            extend: true,
            by_word: false,
        }));
        assert_eq!(feature.query.selected_text(), Some(" "));
        feature.handle_input(key(KeyAction::Delete { by_word: false }));

        assert_eq!(feature.query.text(), "aéword");
        assert!(
            feature
                .query
                .text()
                .is_char_boundary(feature.query.cursor())
        );
    }

    #[test]
    fn plain_horizontal_arrows_hand_off_to_the_grid_only_at_text_boundaries() {
        let mut feature = sized();
        feature.handle_input(text("ab"));
        feature.selected = 1;

        feature.handle_input(key(KeyAction::Left {
            extend: false,
            by_word: false,
        }));
        assert_eq!(feature.query.cursor(), 1);
        assert_eq!(feature.selected, 1);
        feature.handle_input(key(KeyAction::Home { extend: false }));
        assert_eq!(
            feature.query.cursor(),
            0,
            "Home moves the caret, as everywhere"
        );
        assert_eq!(feature.selected, 1);
        feature.handle_input(key(KeyAction::Left {
            extend: false,
            by_word: false,
        }));
        assert_eq!(feature.selected, 0);

        feature.selected = 1;
        feature.handle_input(key(KeyAction::Left {
            extend: true,
            by_word: false,
        }));
        assert_eq!(feature.selected, 1, "Shift+Left never moves the grid");
    }

    #[test]
    fn clipboard_requests_and_completions_preserve_cut_until_the_write_succeeds() {
        let mut feature = sized();
        feature.handle_input(text("rose"));
        feature.handle_input(key(KeyAction::SelectAll));

        feature.handle_input(key(KeyAction::Copy));
        assert!(matches!(
            feature.take_clipboard_intent(),
            Some(OverlayClipboardIntent::Write {
                text,
                cut: false
            }) if text == "rose"
        ));
        feature.handle_input(key(KeyAction::Cut));
        assert!(matches!(
            feature.take_clipboard_intent(),
            Some(OverlayClipboardIntent::Write { cut: true, .. })
        ));
        assert_eq!(
            feature.clipboard_completed(OverlayClipboardCompletion::Write {
                cut: true,
                succeeded: false,
            }),
            OverlayEffect::None
        );
        assert_eq!(feature.query.text(), "rose");
        assert_eq!(
            feature.clipboard_completed(OverlayClipboardCompletion::Write {
                cut: true,
                succeeded: true,
            }),
            OverlayEffect::Redraw
        );
        assert!(feature.query.text().is_empty());

        feature.handle_input(key(KeyAction::Paste));
        assert!(matches!(
            feature.take_clipboard_intent(),
            Some(OverlayClipboardIntent::Read)
        ));
        feature.clipboard_completed(OverlayClipboardCompletion::Read(Some("aurora é".into())));
        assert_eq!(feature.query.text(), "aurora é");
    }

    #[test]
    fn closing_clears_editor_state_and_a_new_chooser_opens_empty() {
        let mut feature = sized();
        feature.handle_input(text("theme"));
        feature.handle_input(key(KeyAction::SelectAll));

        assert_eq!(
            feature.handle_input(key(KeyAction::Dismiss)),
            OverlayEffect::Dismiss
        );
        assert!(feature.query.text().is_empty());
        assert!(feature.query.selection().is_none());
        assert!(chooser().query.text().is_empty());
    }

    #[test]
    fn the_chooser_offers_every_selectable_theme() {
        assert_eq!(sized().themes, Catalogue::built_in().themes().to_vec());
    }

    #[test]
    fn a_multi_row_wheel_event_keeps_its_magnitude() {
        let mut feature = sized();
        assert!(feature.layout().window.max_scroll(feature.themes.len()) >= 3);

        assert_eq!(
            feature.handle_input(SessionInputEvent::PointerScrolled { rows: 3 }),
            OverlayEffect::Redraw
        );
        assert_eq!(feature.scroll, 3);
    }

    #[test]
    fn selection_clamps_at_both_ends() {
        let mut feature = sized();
        feature.selected = 0;

        assert_eq!(feature.move_selection(-1), OverlayEffect::None);
        assert_eq!(feature.selected, 0);

        // Bounded by the list itself, not a number that quietly stops being enough as themes
        // are added.
        for _ in 0..feature.themes.len() {
            feature.move_selection(1);
        }
        assert_eq!(feature.selected, feature.themes.len() - 1);
        assert_eq!(feature.move_selection(1), OverlayEffect::None);
    }

    #[test]
    fn choosing_repaints_in_the_theme_being_picked() {
        let mut feature = sized();
        let target = feature.themes.len() - 1;

        // The chooser has to show the change where it was made, not only after it closes.
        // `select` rather than `choose`: persistence is covered by the store's own round trip,
        // and a unit test must not write the real configuration directory.
        feature.select(target);

        assert_eq!(feature.current, feature.themes[target].theme());
        assert_eq!(feature.selected, target);
    }

    #[test]
    fn choosing_keeps_the_chooser_open() {
        let mut feature = sized();

        // Picking a theme is something a user does by comparing; closing on the first pick would
        // make trying the next one a whole new gesture. Exercised through `select`, since
        // `choose` writes the real configuration directory and a test may not.
        assert!(feature.select(0).is_some());
        assert!(feature.select(feature.themes.len() - 1).is_some());
        // Escape is the only thing that closes it.
        assert_eq!(
            feature.handle_input(key(KeyAction::Dismiss)),
            OverlayEffect::Dismiss
        );
    }

    #[test]
    fn pressing_a_chip_switches_the_view() {
        let mut feature = sized();
        let chip = feature.layout().filter(1);

        let effect = feature.handle_input(SessionInputEvent::PointerReleased {
            serial: 0,
            button: PointerButton::Left,
            time_millis: 0,
            x: chip.x as i32 + 1,
            y: chip.y as i32 + 1,
        });

        assert_eq!(effect, OverlayEffect::Redraw);
        assert_eq!(feature.variants, vec![Variant::ALL[1]]);
        assert!(feature.themes.iter().all(|theme| !theme.is_dark()));
    }

    #[test]
    fn filtering_keeps_the_selection_on_the_same_theme() {
        let mut feature = sized();
        // Land on a dark theme that is not the first one.
        let first = feature.themes[0].key().to_owned();
        let dark = feature
            .themes
            .iter()
            .position(|theme| theme.is_dark() && theme.key() != first)
            .expect("more than one dark theme");
        feature.selected = dark;
        let picked = feature.themes[dark].clone();

        feature.toggle_variant(Variant::Dark);

        // Switching views must not silently move what you were about to pick.
        assert_eq!(feature.themes.get(feature.selected), Some(&picked));
    }

    #[test]
    fn filtering_to_a_view_without_the_selection_falls_to_the_first() {
        let mut feature = sized();
        let dark = feature
            .themes
            .iter()
            .position(CatalogueTheme::is_dark)
            .expect("a dark theme");
        feature.selected = dark;

        feature.toggle_variant(Variant::Light);

        // The theme it was on is not in this view, so it lands somewhere valid rather than
        // pointing past the end of a shorter list.
        assert_eq!(feature.selected, 0);
        assert!(feature.themes.iter().all(|theme| !theme.is_dark()));
        assert!(!feature.themes.is_empty());
    }

    #[test]
    fn chips_are_independent_toggles_and_emptying_them_shows_everything_again() {
        let mut feature = sized();

        feature.toggle_variant(Variant::Dark);
        assert!(feature.themes.iter().all(|theme| theme.is_dark()));

        // A second variant joins the first rather than replacing it.
        feature.toggle_variant(Variant::Light);
        assert_eq!(feature.themes.len(), feature.all.len());

        // And pressing both off says the same thing as never pressing either.
        feature.toggle_variant(Variant::Dark);
        feature.toggle_variant(Variant::Light);
        assert!(feature.variants.is_empty());
        assert_eq!(feature.themes.len(), feature.all.len());
    }

    #[test]
    fn typing_narrows_the_chooser_and_combines_with_a_chip() {
        let mut feature = sized();

        feature.type_into_query("kanagawa");
        assert!(!feature.themes.is_empty());
        assert!(
            feature
                .themes
                .iter()
                .all(|theme| theme.label().to_lowercase().contains("kanagawa"))
        );

        // Both questions still hold: one name, one variant.
        feature.toggle_variant(Variant::Light);
        assert!(
            feature
                .themes
                .iter()
                .all(|theme| !theme.is_dark() && theme.label().to_lowercase().contains("kanagawa"))
        );

        feature.handle_input(key(KeyAction::Backspace { by_word: true }));
        assert!(feature.themes.iter().all(|theme| !theme.is_dark()));
    }

    #[test]
    fn a_press_outside_every_card_is_inert() {
        let feature = sized();

        // Resolved through the layout rather than through `handle_input`, so a press that did
        // land on a card could never persist a theme from inside a test.
        assert_eq!(
            feature.layout().card_at(0.0, 0.0, feature.themes.len(), 0),
            None
        );
    }

    #[test]
    fn the_panel_the_session_clips_to_is_the_one_hit_testing_uses() {
        let feature = sized();

        assert_eq!(feature.panel_bounds(1920, 1080), feature.layout().panel);
    }
}
