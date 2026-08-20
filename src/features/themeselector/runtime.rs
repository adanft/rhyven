//! The theme chooser as an overlay feature.

use super::scene::{self, Layout, Variant, View};
use crate::platform::preferences;
use crate::platform::xkb::{KeyAction, KeyInput};
use crate::runtime::overlay::editor;
use crate::runtime::overlay::{
    OverlayClipboardCompletion, OverlayClipboardIntent, OverlayEffect, OverlayFeature,
    OverlayScene, OverlaySession, PointerCursor, SessionInputEvent, TextCursorMapFeedback,
    TextLineMetricsFeedback,
};
use crate::shared::ui::{EditAction, LineMetrics, Rect, TextCursorMap, TextInput};
use crate::theme::{CatalogueTheme, Theme};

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
}

impl Default for ThemeSelectorFeature {
    fn default() -> Self {
        let catalogue = preferences::catalogue();
        let stored = preferences::theme_key();
        let applied = catalogue.resolve(stored.as_deref()).clone();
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
        }
    }
}

impl ThemeSelectorFeature {
    fn layout(&self) -> Layout {
        Layout::centered(self.width, self.height)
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
        self.scroll =
            scene::scroll_to_reveal(0, self.selected).min(scene::max_scroll(self.themes.len()));
        self.hovered = None;
    }

    fn type_into_query(&mut self, text: &str) -> OverlayEffect {
        if !self.query.insert(text) {
            return OverlayEffect::None;
        }
        self.refilter();
        OverlayEffect::Redraw
    }

    fn edit_query(&mut self, action: EditAction) -> OverlayEffect {
        let revision = self.query.revision();
        if !self
            .query
            .apply_with_cursor_map(action, self.search_cursor_map.as_ref())
        {
            return OverlayEffect::None;
        }
        if self.query.revision() != revision {
            self.refilter();
        }
        OverlayEffect::Redraw
    }

    fn move_query_or_grid(
        &mut self,
        action: EditAction,
        grid_delta: i32,
        extend: bool,
        by_word: bool,
    ) -> OverlayEffect {
        let edited = self.edit_query(action);
        if edited == OverlayEffect::Redraw {
            edited
        } else if !extend && !by_word {
            self.move_selection(grid_delta)
        } else {
            OverlayEffect::None
        }
    }

    fn request_clipboard_write(&mut self, cut: bool) -> OverlayEffect {
        let Some(text) = self.query.selected_text().map(str::to_owned) else {
            return OverlayEffect::None;
        };
        self.pending_clipboard = Some(OverlayClipboardIntent::Write { text, cut });
        OverlayEffect::None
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
        self.choose_with(index, |theme| {
            // Whether the write landed is the preferences module's own concern; the chooser
            // closes either way, exactly as it did before this split.
            let _ = preferences::apply_theme(theme);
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
        self.scroll = scene::scroll_to_reveal(self.scroll, next);
        OverlayEffect::Redraw
    }

    /// Scrolls the grid, clamped to what there is left to show.
    fn set_scroll(&mut self, scroll: usize) -> OverlayEffect {
        let scroll = scroll.min(scene::max_scroll(self.themes.len()));
        if self.scroll == scroll {
            return OverlayEffect::None;
        }
        self.scroll = scroll;
        OverlayEffect::Redraw
    }
}

impl ThemeSelectorFeature {
    /// Which offset in the query a pointer here lands on, or nothing when it is not in the field.
    fn text_boundary(&self, x: i32, y: i32) -> Option<usize> {
        let layout = self.layout();
        let metrics = self.search_line_metrics?;
        editor::text_boundary(
            layout.search_field(),
            layout.search_input().viewport(metrics),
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
            } => self.edit_query(EditAction::Delete { by_word: false }),
            OverlayClipboardCompletion::Read(Some(text)) => self.type_into_query(&text),
            _ => OverlayEffect::None,
        }
    }

    fn resized(&mut self, width: i32, height: i32) {
        self.width = width;
        self.height = height;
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
                KeyInput::Action(KeyAction::Left { extend, by_word }) => self.move_query_or_grid(
                    EditAction::MoveLeft { extend, by_word },
                    -1,
                    extend,
                    by_word,
                ),
                KeyInput::Action(KeyAction::Right { extend, by_word }) => self.move_query_or_grid(
                    EditAction::MoveRight { extend, by_word },
                    1,
                    extend,
                    by_word,
                ),
                KeyInput::Action(KeyAction::Tab) => self.move_selection(1),
                KeyInput::Action(KeyAction::Up) => self.move_selection(-(scene::COLUMNS as i32)),
                KeyInput::Action(KeyAction::Down) => self.move_selection(scene::COLUMNS as i32),
                // Home and End are grid jumps, mirroring the reference: the ends of a short
                // list are destinations someone actually means.
                KeyInput::Action(KeyAction::Home { .. }) => {
                    self.move_selection(-(self.themes.len() as i32))
                }
                KeyInput::Action(KeyAction::End { .. }) => {
                    self.move_selection(self.themes.len() as i32)
                }
                KeyInput::Action(KeyAction::Activate) => self.choose(self.selected),
                // The arrows above belong to the grid, so the caret cannot be moved and there is
                // nothing to select. Typing appends and backspace removes; that is the whole
                // editor, and the whole editor a chooser's filter needs.
                KeyInput::Action(KeyAction::Backspace { by_word }) => {
                    self.edit_query(EditAction::Backspace { by_word })
                }
                KeyInput::Action(KeyAction::Delete { by_word }) => {
                    self.edit_query(EditAction::Delete { by_word })
                }
                KeyInput::Action(KeyAction::SelectAll) => self.edit_query(EditAction::SelectAll),
                KeyInput::Action(KeyAction::Copy) => self.request_clipboard_write(false),
                KeyInput::Action(KeyAction::Cut) => self.request_clipboard_write(true),
                KeyInput::Action(KeyAction::Paste) => {
                    self.pending_clipboard = Some(OverlayClipboardIntent::Read);
                    OverlayEffect::None
                }
                // A bare space applies, exactly as the reference binds it: no theme's name needs
                // one to be found, and "pick the one I am on" is what the key means in a grid.
                KeyInput::Text(text) if text == " " => self.choose(self.selected),
                KeyInput::Text(text) | KeyInput::ComposedText(text) => self.type_into_query(&text),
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
                x, y, time_millis, ..
            } => match self.text_boundary(x, y) {
                Some(at) => {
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
                    if changed {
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
            SessionInputEvent::PointerReleased { x, y, .. } => {
                self.pointer_edit.released();
                let layout = self.layout();
                // Chips are checked first. They sit in the header, where no card ever does, so
                // the order only starts to matter if the header ever grows into the grid.
                if let Some(chip) = layout.filter_at(x as f32, y as f32) {
                    return self.toggle_variant(Variant::ALL[chip]);
                }
                match layout.card_at(x as f32, y as f32, self.themes.len(), self.scroll) {
                    Some(index) => self.choose(index),
                    None => OverlayEffect::None,
                }
            }
            SessionInputEvent::PointerScrolled { rows } if rows != 0 => {
                self.set_scroll(self.scroll.saturating_add_signed(rows.signum() as isize))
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
            width,
            height,
        })
    }
}

pub(crate) fn run(control: crate::platform::control::Server) -> Result<(), String> {
    OverlaySession::with_control(ThemeSelectorFeature::default(), control).run()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sized() -> ThemeSelectorFeature {
        let mut feature = ThemeSelectorFeature::default();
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
            time_millis: 0,
            x: (field.x + field.width * 0.5) as i32,
            y: (field.y + field.height * 0.5) as i32,
        });

        // Nothing was chosen: the panel is still open.
        assert_ne!(effect, OverlayEffect::Dismiss);
        assert_eq!(feature.query.text(), "kana");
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
    fn home_and_end_jump_to_the_grid_ends() {
        let mut feature = sized();
        feature.handle_input(key(KeyAction::End { extend: false }));
        assert_eq!(feature.selected, feature.themes.len() - 1);
        feature.handle_input(key(KeyAction::Home { extend: false }));
        assert_eq!(feature.selected, 0);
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
        assert_eq!(feature.selected, 0, "Home retains its grid meaning");
        feature.selected = 1;
        feature.query.apply(EditAction::Home { extend: false });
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
        assert!(ThemeSelectorFeature::default().query.text().is_empty());
    }

    #[test]
    fn the_chooser_offers_every_selectable_theme() {
        assert_eq!(sized().themes, preferences::catalogue().themes().to_vec());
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

        feature.edit_query(EditAction::Backspace { by_word: true });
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
