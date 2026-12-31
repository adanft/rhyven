//! The questions the window asks: a name, what to do about a name that is taken, whether to empty the
//! trash, and whether to leave while something is still being done.

use super::properties::Properties;
use super::scene::over;
use crate::platform::file_ops::{Answer, Conflict};
use crate::platform::trash::Trashed;
use crate::runtime::overlay::OverlayScene;
use crate::runtime::overlay::editor::Line;
use crate::shared::i18n::{Language, tr};
use crate::shared::ui::{
    Border, Field, FieldLead, Modal, Rect, TextAlignment, TextInput, field, modal, pill,
};
use crate::theme::Palette;
use std::path::PathBuf;

const WIDTH: f32 = 460.0;
const LINE: f32 = 18.0;
const TEXT_SIZE: f32 = 14.0;

pub(super) enum Dialog {
    Name {
        /// What is being renamed; `None` for a folder about to be made.
        renaming: Option<PathBuf>,
        input: TextInput,
        /// What the field held when it opened, to tell whether anything was changed.
        original: String,
        error: Option<&'static str>,
    },
    Conflict {
        conflict: Conflict,
        /// Whether the answer is to stand for the entries still to come.
        always: bool,
    },
    /// Holds what would be deleted: the count it gives and what goes are the same things.
    Emptying(Vec<Trashed>),
    /// Not a question at all, but it stands where one does.
    Properties(Box<Properties>),
    Leaving {
        /// Whether what is being done is deleting, which nothing takes back.
        emptying: bool,
    },
}

/// What a press in a dialog means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Choice {
    Confirm,
    Cancel,
    Answer(Answer),
    /// Turns "for all of them" on or off.
    Always,
    Leave,
    /// Gives or takes one of the nine permissions.
    Permission(u32),
}

impl Dialog {
    pub(super) fn new_folder(language: Language) -> Self {
        let mut input = TextInput::default();
        input.insert(tr(language, "New Folder"));
        input.apply(crate::shared::ui::EditAction::SelectAll);
        Self::Name {
            renaming: None,
            original: String::new(),
            input,
            error: None,
        }
    }

    /// The name without its extension is what is picked, being what people change. One too long for a
    /// field opens empty, over the name as it is.
    pub(super) fn rename(path: PathBuf, name: &str, directory: bool) -> Self {
        let mut input = TextInput::default();
        input.insert(name);
        let stem = name
            .rfind('.')
            .filter(|at| *at > 0 && !directory)
            .unwrap_or(name.len());
        input.place_caret(0);
        input.move_to(stem, true);
        Self::Name {
            renaming: Some(path),
            original: name.to_owned(),
            input,
            error: None,
        }
    }

    /// Buttons from the leading edge to the trailing one, the last being the one Enter presses.
    fn buttons(&self) -> Vec<(Choice, &'static str)> {
        match self {
            Self::Name { renaming, .. } => vec![
                (Choice::Cancel, "Cancel"),
                (
                    Choice::Confirm,
                    if renaming.is_some() {
                        "Rename"
                    } else {
                        "Create"
                    },
                ),
            ],
            // Nothing is lost by it either: each file both have is asked about.
            Self::Conflict { conflict, .. } if conflict.folders => vec![
                (Choice::Answer(Answer::Stop), "Cancel"),
                (Choice::Answer(Answer::Skip), "Skip"),
                (Choice::Answer(Answer::KeepBoth), "Keep Both"),
                (Choice::Answer(Answer::Merge), "Merge"),
            ],
            // What Enter does here is the one that loses nothing.
            Self::Conflict { .. } => vec![
                (Choice::Answer(Answer::Stop), "Cancel"),
                (Choice::Answer(Answer::Skip), "Skip"),
                (Choice::Answer(Answer::Replace), "Replace"),
                (Choice::Answer(Answer::KeepBoth), "Keep Both"),
            ],
            Self::Emptying(_) => vec![(Choice::Confirm, "Empty Trash"), (Choice::Cancel, "Cancel")],
            Self::Properties(_) => vec![(Choice::Cancel, "Close")],
            Self::Leaving { .. } => vec![
                (Choice::Leave, "Stop and Close"),
                (Choice::Cancel, "Keep Working"),
            ],
        }
    }

    pub(super) fn default_choice(&self) -> Choice {
        self.buttons()
            .last()
            .map_or(Choice::Cancel, |(choice, _)| *choice)
    }

    /// What Escape and the close of the question mean.
    pub(super) fn dismissal(&self) -> Choice {
        match self {
            Self::Conflict { .. } => Choice::Answer(Answer::Stop),
            _ => Choice::Cancel,
        }
    }

    fn blocks(&self) -> Vec<f32> {
        match self {
            Self::Name { error, .. } => {
                let mut blocks = vec![modal::TITLE_SIZE, field::HEIGHT];
                if error.is_some() {
                    blocks.push(LINE);
                }
                blocks.push(pill::HEIGHT);
                blocks
            }
            Self::Conflict { conflict, .. } => {
                let mut blocks = vec![modal::TITLE_SIZE, LINE, LINE];
                if conflict.more {
                    blocks.push(LINE);
                }
                blocks.push(pill::HEIGHT);
                blocks
            }
            Self::Emptying(_) => vec![modal::TITLE_SIZE, LINE, LINE, pill::HEIGHT],
            Self::Properties(properties) => {
                let mut blocks = vec![modal::TITLE_SIZE];
                blocks.extend(properties.blocks());
                blocks.push(pill::HEIGHT);
                blocks
            }
            Self::Leaving { .. } => vec![modal::TITLE_SIZE, LINE, pill::HEIGHT],
        }
    }

    fn modal(&self, size: (i32, i32)) -> Modal {
        Modal::centered(size.0, size.1, WIDTH, &self.blocks())
    }

    fn placed(&self, size: (i32, i32), language: Language) -> Vec<(Choice, &'static str, Rect)> {
        let blocks = self.blocks();
        let band = self.modal(size).block(&blocks, blocks.len() - 1);
        let buttons = self.buttons();
        let widths: Vec<f32> = buttons
            .iter()
            .map(|(_, label)| modal::ANSWER_PILL.budgeted(tr(language, label)))
            .collect();
        buttons
            .into_iter()
            .enumerate()
            .map(|(index, (choice, label))| {
                (choice, label, Modal::trailing_row(band, &widths, index))
            })
            .collect()
    }

    /// The field a name is typed in, for the one dialog that has one.
    pub(super) fn field(&self, size: (i32, i32)) -> Option<Field> {
        matches!(self, Self::Name { .. }).then(|| {
            Field::new(self.modal(size).block(&self.blocks(), 1), FieldLead::Plain).focused(true)
        })
    }

    pub(super) fn at(
        &self,
        x: f32,
        y: f32,
        size: (i32, i32),
        language: Language,
    ) -> Option<Choice> {
        let button = self
            .placed(size, language)
            .into_iter()
            .find(|(_, _, bounds)| bounds.contains(x, y))
            .map(|(choice, ..)| choice);
        button.or_else(|| {
            if let Self::Properties(properties) = self {
                let block = self.modal(size).block(&self.blocks(), 2);
                properties
                    .permissions()
                    .filter(|_| properties.may_change())?;
                let mut switches = properties.switches(block).into_iter();
                return switches
                    .find(|(_, cell)| cell.contains(x, y))
                    .map(|(bit, _)| Choice::Permission(bit));
            }
            let Self::Conflict { conflict, .. } = self else {
                return None;
            };
            let row = self.modal(size).block(&self.blocks(), 3);
            (conflict.more && row.contains(x, y)).then_some(Choice::Always)
        })
    }

    pub(super) fn compose(
        &self,
        scene: &mut OverlayScene,
        size: (i32, i32),
        line: Option<Line<'_>>,
        hovered: Option<Choice>,
        palette: &Palette,
        language: Language,
    ) {
        let (modal, blocks) = (self.modal(size), self.blocks());
        scene.overlays.push(modal.scrim_shape(palette));
        // The window's own ground is the tone of the sheet, so an edge is what parts them.
        let mut sheet = modal.dialog_shape(palette);
        sheet.border = Some(Border {
            width: 1.0,
            color: palette.border,
        });
        scene.overlays.push(sheet);
        let mut say = |index: usize, text: &str, size: f32, ink| {
            let band = modal.block(&blocks, index);
            over(scene, text, band, size, ink, TextAlignment::Start);
        };
        match self {
            Self::Name {
                renaming,
                error,
                original,
                ..
            } => {
                let title = if renaming.is_some() {
                    "Rename"
                } else {
                    "New Folder"
                };
                say(0, tr(language, title), modal::TITLE_SIZE, palette.text);
                if let Some(error) = error {
                    say(2, tr(language, error), TEXT_SIZE, palette.warning);
                }
                if let (Some(line), Some(field)) = (line, self.field(size)) {
                    scene.overlays.push(field.rounded_rect(palette));
                    line.draw(scene, field, palette, original);
                }
            }
            Self::Conflict { conflict, always } => {
                let (title, note) = if conflict.folders {
                    (
                        "There is a folder with this name",
                        "Merging adds what is new and asks about each file both have.",
                    )
                } else {
                    (
                        "This name is already taken",
                        "Replacing it moves the one already there to the trash.",
                    )
                };
                say(0, tr(language, title), modal::TITLE_SIZE, palette.text);
                say(1, &conflict.name, TEXT_SIZE, palette.text);
                let note = tr(language, note);
                say(2, note, TEXT_SIZE, palette.text_muted);
                if conflict.more {
                    let mark = if *always { "\u{2611}" } else { "\u{2610}" };
                    let label = tr(language, "Do this for all of them");
                    let ink = if hovered == Some(Choice::Always) {
                        palette.text
                    } else {
                        palette.text_muted
                    };
                    say(3, &format!("{mark}  {label}"), TEXT_SIZE, ink);
                }
            }
            Self::Emptying(items) => {
                let title = tr(language, "Empty the trash?");
                say(0, title, modal::TITLE_SIZE, palette.text);
                let count = items.len();
                let noun = tr(language, if count == 1 { "item" } else { "items" });
                say(1, &format!("{count} {noun}"), TEXT_SIZE, palette.text);
                let note = tr(language, "Deleted for good. This cannot be undone.");
                say(2, note, TEXT_SIZE, palette.warning);
            }
            Self::Properties(properties) => {
                say(0, &properties.name, modal::TITLE_SIZE, palette.text);
                let inner: Vec<Rect> = (1..blocks.len() - 1)
                    .map(|index| modal.block(&blocks, index))
                    .collect();
                let hovered = match hovered {
                    Some(Choice::Permission(bit)) => Some(bit),
                    _ => None,
                };
                properties.compose(scene, &inner, hovered, palette, language);
            }
            Self::Leaving { emptying } => {
                let (title, note) = if *emptying {
                    (
                        "The trash is still being emptied",
                        "What has not been deleted yet stays in the trash.",
                    )
                } else {
                    (
                        "Files are still being copied or moved",
                        "What is unfinished is discarded. Nothing is lost.",
                    )
                };
                say(0, tr(language, title), modal::TITLE_SIZE, palette.text);
                say(1, tr(language, note), TEXT_SIZE, palette.text_muted);
            }
        }
        let main = self.default_choice();
        for (choice, label, bounds) in self.placed(size, language) {
            let (fill, ink) =
                modal::answer_colors(palette, choice == main, hovered == Some(choice));
            scene.overlays.push(pill::capsule(bounds, fill));
            over(
                scene,
                tr(language, label),
                modal::ANSWER_PILL.label_box(bounds),
                modal::ANSWER_TEXT_SIZE,
                ink,
                TextAlignment::Center,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conflict(more: bool) -> Dialog {
        Dialog::Conflict {
            conflict: Conflict {
                name: "a.txt".into(),
                more,
                folders: false,
            },
            always: false,
        }
    }

    fn folders() -> Dialog {
        Dialog::Conflict {
            conflict: Conflict {
                name: "photos".into(),
                more: true,
                folders: true,
            },
            always: false,
        }
    }

    #[test]
    fn renaming_picks_the_name_and_leaves_its_extension() {
        let picked = |name: &str, directory| match Dialog::rename("/x".into(), name, directory) {
            Dialog::Name { input, .. } => input.selected_text().map(str::to_owned),
            _ => None,
        };
        assert_eq!(
            picked("photo.final.png", false).as_deref(),
            Some("photo.final")
        );
        assert_eq!(picked("v1.2", true).as_deref(), Some("v1.2"));
        assert_eq!(picked(".bashrc", false).as_deref(), Some(".bashrc"));
        assert_eq!(
            picked(&"x".repeat(200), false),
            None,
            "never a shortened one"
        );
    }

    #[test]
    fn nothing_that_takes_something_away_is_what_enter_does() {
        assert_eq!(
            conflict(true).default_choice(),
            Choice::Answer(Answer::KeepBoth)
        );
        assert_eq!(conflict(true).dismissal(), Choice::Answer(Answer::Stop));
        assert_eq!(folders().default_choice(), Choice::Answer(Answer::Merge));
        let offered = folders().buttons();
        assert!(
            offered
                .iter()
                .all(|(choice, _)| *choice != Choice::Answer(Answer::Replace))
        );
        for dialog in [
            Dialog::Emptying(Vec::new()),
            Dialog::Leaving { emptying: true },
        ] {
            assert_eq!(dialog.default_choice(), Choice::Cancel);
            assert_eq!(dialog.dismissal(), Choice::Cancel);
        }
    }

    #[test]
    fn every_button_fits_and_is_found_down_to_the_smallest_window() {
        for size in [super::super::MIN_SIZE, (960, 620)] {
            for language in Language::ALL {
                for dialog in [
                    Dialog::new_folder(language),
                    conflict(false),
                    conflict(true),
                    folders(),
                    Dialog::Emptying(Vec::new()),
                    Dialog::Properties(Box::new(super::super::properties::tests::one(0o644, true))),
                    Dialog::Leaving { emptying: false },
                ] {
                    let sheet = dialog.modal(size).content();
                    assert!(sheet.y >= 0.0 && sheet.y + sheet.height <= size.1 as f32 + 0.5);
                    for (choice, _, bounds) in dialog.placed(size, language) {
                        assert!(bounds.x >= sheet.x - 0.5, "{choice:?} at {size:?}");
                        let middle = (bounds.x + bounds.width * 0.5, bounds.y + 5.0);
                        assert_eq!(dialog.at(middle.0, middle.1, size, language), Some(choice));
                    }
                }
            }
        }
    }

    #[test]
    fn one_answer_for_all_is_offered_only_when_there_are_more() {
        let size = (960, 620);
        let row = conflict(true)
            .modal(size)
            .block(&conflict(true).blocks(), 3);
        let at = |dialog: &Dialog| dialog.at(row.x + 5.0, row.y + 5.0, size, Language::En);
        assert_eq!(at(&conflict(true)), Some(Choice::Always));
        assert_ne!(at(&conflict(false)), Some(Choice::Always));
    }

    #[test]
    fn a_permission_is_switched_only_by_who_owns_the_file() {
        let size = (960, 620);
        let sheet = |mine| {
            let properties = super::super::properties::tests::one(0o644, mine);
            Dialog::Properties(Box::new(properties))
        };
        let dialog = sheet(true);
        let block = dialog.modal(size).block(&dialog.blocks(), 2);
        let Dialog::Properties(properties) = &dialog else {
            unreachable!()
        };
        for (bit, cell) in properties.switches(block) {
            let at = |dialog: &Dialog| dialog.at(cell.x + 5.0, cell.y + 5.0, size, Language::En);
            assert_eq!(at(&dialog), Some(Choice::Permission(bit)));
            assert_eq!(at(&sheet(false)), None);
        }
    }
}
