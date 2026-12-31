//! The menu a right click opens: what it offers, where it sits and how it is drawn.

use super::model::SortKey;
use super::scene::{over, over_glyph};
use crate::runtime::overlay::OverlayScene;
use crate::shared::i18n::{Language, tr};
use crate::shared::ui::role::ChoiceColors;
use crate::shared::ui::{Border, CornerRadii, Modal, Rect, RoundedRect, TextAlignment};
use crate::theme::{Palette, Theme};

const WIDTH: f32 = 230.0;
const ROW: f32 = 30.0;
const PADDING: f32 = 6.0;
const GLYPH: f32 = 14.0;
const GLYPH_SLOT: f32 = 34.0;
const MARGIN: f32 = 4.0;
const RADIUS: f32 = Theme::DEFAULT.metrics.radius.lg;
const ROW_RADIUS: f32 = Theme::DEFAULT.metrics.radius.md;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Command {
    Open,
    Cut,
    Copy,
    Paste,
    Rename,
    Trash,
    NewFolder,
    Terminal,
    Extract,
    Compress,
    Restore,
    EmptyTrash,
    SelectAll,
    Undo,
    Properties,
    Sort(SortKey),
}

impl Command {
    const fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Cut => "Cut",
            Self::Copy => "Copy",
            Self::Paste => "Paste",
            Self::Rename => "Rename",
            Self::Trash => "Move to Trash",
            Self::NewFolder => "New Folder",
            Self::Terminal => "Open Terminal Here",
            Self::Extract => "Extract Here",
            Self::Compress => "Compress",
            Self::Restore => "Restore",
            Self::EmptyTrash => "Empty Trash",
            Self::SelectAll => "Select All",
            Self::Undo => "Undo",
            Self::Properties => "Properties",
            Self::Sort(SortKey::Name) => "Sort by Name",
            Self::Sort(SortKey::Size) => "Sort by Size",
            Self::Sort(SortKey::Modified) => "Sort by Date",
        }
    }

    /// Whether it means anything there. What is in the trash is looked at, put back or deleted; all
    /// the rest is for folders.
    pub(super) const fn belongs(self, in_trash: bool) -> bool {
        match self {
            Self::Restore | Self::EmptyTrash => in_trash,
            Self::SelectAll | Self::Undo | Self::Properties | Self::Sort(_) => true,
            _ => !in_trash,
        }
    }

    /// What the toolbar's own button does.
    pub(super) const fn primary(in_trash: bool) -> Self {
        if in_trash {
            Self::EmptyTrash
        } else {
            Self::NewFolder
        }
    }

    const fn glyph(self) -> &'static str {
        match self {
            Self::Open => "\u{f08e}",
            Self::Cut => "\u{f0c4}",
            Self::Copy => "\u{f0c5}",
            Self::Paste => "\u{f0ea}",
            Self::Rename => "\u{f044}",
            Self::Trash => "\u{f1f8}",
            Self::NewFolder => "\u{f07b}",
            Self::Terminal => "\u{f120}",
            Self::Extract => "\u{f0aeb}",
            Self::Compress => "\u{f05c4}",
            Self::Restore => "\u{f0819}",
            Self::EmptyTrash => "\u{f05e9}",
            Self::SelectAll => "\u{f046}",
            Self::Undo => "\u{f0e2}",
            Self::Properties => "\u{f05a}",
            Self::Sort(_) => "\u{f0dc}",
        }
    }
}

/// What can be done from here, for the menu to offer only that.
#[derive(Debug, Clone, Copy)]
pub(super) struct Situation {
    pub(super) in_trash: bool,
    /// Whether there is anything to empty.
    pub(super) holds_any: bool,
    pub(super) picked: usize,
    /// Whether the one picked is a folder.
    pub(super) picked_folder: bool,
    /// Whether everything picked is an archive.
    pub(super) picked_archives: bool,
    pub(super) can_paste: bool,
    pub(super) can_undo: bool,
    /// What the entries go by, and whether backwards.
    pub(super) sorted: (SortKey, bool),
}

impl Situation {
    fn commands(self) -> Vec<Command> {
        let mut commands = Vec::new();
        let mut offer = |command: Command, on| {
            if on && command.belongs(self.in_trash) {
                commands.push(command);
            }
        };
        let some = self.picked > 0;
        offer(Command::Open, some);
        offer(Command::NewFolder, !some);
        offer(Command::Cut, some);
        offer(Command::Copy, some);
        offer(Command::Paste, self.can_paste);
        offer(Command::Rename, self.picked == 1);
        offer(Command::Trash, some);
        offer(
            Command::Terminal,
            !some || (self.picked == 1 && self.picked_folder),
        );
        offer(Command::Extract, some && self.picked_archives);
        offer(Command::Compress, some);
        offer(Command::Restore, some);
        offer(Command::EmptyTrash, !some && self.holds_any);
        offer(Command::SelectAll, !some);
        offer(Command::Undo, self.can_undo);
        // Of what is picked, or of the folder. The trash is not one.
        offer(Command::Properties, some || !self.in_trash);
        // The titles of the columns do this too, and a grid has none.
        for key in [SortKey::Name, SortKey::Size, SortKey::Modified] {
            offer(Command::Sort(key), !some);
        }
        commands
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Menu {
    commands: Vec<Command>,
    sorted: (SortKey, bool),
    bounds: Rect,
    pub(super) highlighted: Option<usize>,
}

impl Menu {
    /// Opens from the pointer, turned back wherever it would leave the window.
    pub(super) fn open(situation: Situation, at: (f32, f32), window: Rect) -> Self {
        let commands = situation.commands();
        let height = commands.len() as f32 * ROW + PADDING * 2.0;
        let fit = |at: f32, length: f32, room: f32| {
            let flipped = if at + length + MARGIN > room {
                at - length
            } else {
                at
            };
            flipped.min(room - length - MARGIN).max(MARGIN)
        };
        Self {
            bounds: Rect::new(
                fit(at.0, WIDTH, window.width),
                fit(at.1, height, window.height),
                WIDTH,
                height,
            ),
            commands,
            sorted: situation.sorted,
            highlighted: None,
        }
    }

    fn row(&self, index: usize) -> Rect {
        Rect::new(
            self.bounds.x + PADDING,
            self.bounds.y + PADDING + index as f32 * ROW,
            self.bounds.width - PADDING * 2.0,
            ROW,
        )
    }

    pub(super) fn at(&self, x: f32, y: f32) -> Option<usize> {
        (0..self.commands.len()).find(|index| self.row(*index).contains(x, y))
    }

    pub(super) fn command(&self, index: usize) -> Option<Command> {
        self.commands.get(index).copied()
    }

    /// Moves the highlight by one, around the ends.
    pub(super) fn step(&mut self, down: bool) {
        let count = self.commands.len();
        self.highlighted = match (self.highlighted, down) {
            _ if count == 0 => None,
            (None, true) => Some(0),
            (None, false) => Some(count - 1),
            (Some(at), true) => Some((at + 1) % count),
            (Some(at), false) => Some((at + count - 1) % count),
        };
    }

    pub(super) fn compose(&self, scene: &mut OverlayScene, palette: &Palette, language: Language) {
        let mut sheet = RoundedRect::new(
            self.bounds,
            CornerRadii::all(RADIUS),
            Modal::dialog_color(palette),
        );
        sheet.border = Some(Border {
            width: 1.0,
            color: palette.border,
        });
        scene.overlays.push(sheet);
        let choice = ChoiceColors::resolve(palette);
        for (index, command) in self.commands.iter().enumerate() {
            let row = self.row(index);
            let ink = if self.highlighted == Some(index) {
                scene.overlays.push(RoundedRect::new(
                    row,
                    CornerRadii::all(ROW_RADIUS),
                    choice.hover,
                ));
                choice.ink
            } else {
                palette.text
            };
            let slot = Rect::new(row.x, row.y, GLYPH_SLOT, row.height);
            over_glyph(scene, command.glyph(), slot, GLYPH, ink);
            let label = Rect::new(
                row.x + GLYPH_SLOT,
                row.y,
                row.width - GLYPH_SLOT - PADDING,
                row.height,
            );
            let name = tr(language, command.label());
            let marked = match command {
                Command::Sort(key) if *key == self.sorted.0 => {
                    format!("{name} {}", order_mark(self.sorted.1))
                }
                _ => name.to_owned(),
            };
            over(scene, &marked, label, 14.0, ink, TextAlignment::Start);
        }
    }
}

/// Beside the name of what the entries go by, in the menu as over a column.
pub(super) const fn order_mark(descending: bool) -> &'static str {
    if descending { "\u{2193}" } else { "\u{2191}" }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nothing() -> Situation {
        Situation {
            in_trash: false,
            holds_any: false,
            picked: 0,
            picked_folder: false,
            picked_archives: false,
            can_paste: false,
            can_undo: false,
            sorted: (SortKey::Name, false),
        }
    }

    const WINDOW: Rect = Rect::new(0.0, 0.0, 960.0, 620.0);

    #[test]
    fn it_offers_only_what_can_be_done() {
        let offered = |picked, can_paste, can_undo| {
            Situation {
                picked,
                can_paste,
                can_undo,
                ..nothing()
            }
            .commands()
        };
        use Command::*;
        const BY: [Command; 3] = [
            Sort(SortKey::Name),
            Sort(SortKey::Size),
            Sort(SortKey::Modified),
        ];
        let and_sort = |first: &[Command]| [first, &BY].concat();
        assert_eq!(
            offered(0, false, false),
            and_sort(&[NewFolder, Terminal, SelectAll, Properties])
        );
        assert_eq!(
            offered(0, true, true),
            and_sort(&[NewFolder, Paste, Terminal, SelectAll, Undo, Properties])
        );
        assert_eq!(
            offered(1, false, false),
            [Open, Cut, Copy, Rename, Trash, Compress, Properties]
        );
        assert_eq!(
            offered(3, false, false),
            [Open, Cut, Copy, Trash, Compress, Properties]
        );

        let folders = |picked| {
            Situation {
                picked,
                picked_folder: true,
                ..nothing()
            }
            .commands()
        };
        assert_eq!(
            folders(1),
            [
                Open, Cut, Copy, Rename, Trash, Terminal, Compress, Properties
            ]
        );
        assert_eq!(
            folders(2),
            [Open, Cut, Copy, Trash, Compress, Properties],
            "one place at a time"
        );

        let archives = Situation {
            picked: 2,
            picked_archives: true,
            ..nothing()
        };
        assert_eq!(
            archives.commands(),
            [Open, Cut, Copy, Trash, Extract, Compress, Properties]
        );

        let in_trash = |picked, holds_any| {
            Situation {
                picked_folder: true,
                in_trash: true,
                holds_any,
                picked,
                can_paste: true,
                ..nothing()
            }
            .commands()
        };
        assert_eq!(in_trash(2, true), [Restore, Properties]);
        assert_eq!(in_trash(0, true), and_sort(&[EmptyTrash, SelectAll]));
        assert_eq!(
            in_trash(0, false),
            and_sort(&[SelectAll]),
            "nothing to empty"
        );
    }

    #[test]
    fn it_stays_inside_the_window_wherever_it_is_opened() {
        for at in [(0.0, 0.0), (959.0, 619.0), (900.0, 10.0), (10.0, 600.0)] {
            let menu = Menu::open(
                Situation {
                    picked: 1,
                    ..nothing()
                },
                at,
                WINDOW,
            );
            let Rect {
                x,
                y,
                width,
                height,
            } = menu.bounds;
            assert!(x >= 0.0 && y >= 0.0, "{at:?}");
            assert!(
                x + width <= WINDOW.width && y + height <= WINDOW.height,
                "{at:?}"
            );
        }
    }

    #[test]
    fn arrows_go_round_and_a_press_finds_the_row_under_it() {
        let mut menu = Menu::open(nothing(), (100.0, 100.0), WINDOW);
        menu.step(false);
        assert_eq!(menu.highlighted, Some(6), "the last of seven");
        menu.step(true);
        assert_eq!(menu.highlighted, Some(0));
        let row = menu.row(1);
        assert_eq!(menu.at(row.x + 5.0, row.y + 5.0), Some(1));
        assert_eq!(menu.at(5.0, 5.0), None);
    }
}
