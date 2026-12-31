//! What is known about the entries picked, and who may do what with the one.
//!
//! State and geometry of one question among the dialogs. Finding it out is `platform::details`'s and
//! changing it `platform::file_ops`'s.

use super::scene::{date, human_size, over};
use crate::platform::details::{Details, Totals};
use crate::runtime::overlay::OverlayScene;
use crate::shared::i18n::{Language, tr};
use crate::shared::ui::role::ChoiceColors;
use crate::shared::ui::{Border, CornerRadii, Rect, RoundedRect, TextAlignment};
use crate::theme::Palette;
use std::path::PathBuf;

pub(super) const LINE: f32 = 20.0;
const TEXT_SIZE: f32 = 13.0;
const LABEL_WIDTH: f32 = 120.0;
const BOX: f32 = 16.0;
const WHO: [&str; 3] = ["Owner", "Group", "Others"];
const MAY: [&str; 3] = ["Read", "Write", "Execute"];

pub(super) struct Properties {
    /// What they are asked about. One of them can have its permissions changed.
    pub(super) paths: Vec<PathBuf>,
    /// The name of the one, or how many.
    pub(super) name: String,
    /// The folder they are in, or were in before the trash.
    pub(super) place: String,
    pub(super) folder: bool,
    /// Whether it is somewhere its permissions are nobody's to change.
    pub(super) fixed: bool,
    pub(super) details: Option<Details>,
    pub(super) totals: Totals,
}

impl Properties {
    /// Label and value, in order. What is not known is left out rather than left blank, except the
    /// size, which is on its way.
    fn rows(&self, language: Language) -> Vec<(&'static str, String)> {
        let mut rows = Vec::new();
        let details = self.details.as_ref();
        if self.paths.len() == 1 {
            let kind = if self.folder {
                Some(tr(language, "Folder").to_owned())
            } else {
                details.and_then(|details| details.kind.clone())
            };
            rows.push(("Kind", kind.unwrap_or_default()));
        }
        rows.push(("Location", self.place.clone()));
        rows.push(("Size", self.size(language)));
        if self.paths.len() == 1 {
            let day = |time: Option<_>| time.and_then(date).unwrap_or_default();
            rows.push(("Modified", day(details.and_then(|it| it.modified))));
            rows.push(("Created", day(details.and_then(|it| it.created))));
        }
        rows
    }

    fn size(&self, language: Language) -> String {
        let Totals {
            bytes,
            inside,
            partial,
            done,
        } = self.totals;
        let mut size = human_size(bytes);
        if inside > 0 {
            let noun = tr(language, if inside == 1 { "item" } else { "items" });
            size = format!("{size} \u{b7} {inside} {noun}");
        }
        match (done, partial) {
            (false, _) => size + "\u{2026}",
            // Some of it belongs to somebody else and could not be looked into.
            (true, true) => size + "+",
            (true, false) => size,
        }
    }

    pub(super) fn permissions(&self) -> Option<u32> {
        self.details.as_ref()?.permissions
    }

    pub(super) fn may_change(&self) -> bool {
        !self.fixed && self.details.as_ref().is_some_and(|details| details.mine)
    }

    /// The heights between the title and the button. Always the same ones for the same files, so
    /// nothing moves as answers come in.
    pub(super) fn blocks(&self) -> Vec<f32> {
        let rows = if self.paths.len() == 1 { 5.0 } else { 2.0 };
        let mut blocks = vec![rows * LINE];
        if self.paths.len() == 1 {
            blocks.push(LINE * 4.0);
        }
        blocks
    }

    /// Where each permission is switched, with the bit it stands for.
    pub(super) fn switches(&self, block: Rect) -> Vec<(u32, Rect)> {
        let column = (block.width - LABEL_WIDTH) / MAY.len() as f32;
        (0..9_u32)
            .map(|at| {
                let (who, may) = ((at / 3) as f32, (at % 3) as f32);
                let cell = Rect::new(
                    block.x + LABEL_WIDTH + may * column,
                    block.y + (who + 1.0) * LINE,
                    column,
                    LINE,
                );
                (0o400 >> at, cell)
            })
            .collect()
    }

    pub(super) fn compose(
        &self,
        scene: &mut OverlayScene,
        blocks: &[Rect],
        hovered: Option<u32>,
        palette: &Palette,
        language: Language,
    ) {
        for (at, (label, value)) in self.rows(language).into_iter().enumerate() {
            let line = Rect::new(
                blocks[0].x,
                blocks[0].y + at as f32 * LINE,
                LABEL_WIDTH,
                LINE,
            );
            let mut say = |text: &str, bounds, ink| {
                over(scene, text, bounds, TEXT_SIZE, ink, TextAlignment::Start);
            };
            say(tr(language, label), line, palette.text_muted);
            let room = Rect::new(
                line.x + LABEL_WIDTH,
                line.y,
                blocks[0].width - LABEL_WIDTH,
                LINE,
            );
            say(&value, room, palette.text);
        }
        let (Some(block), Some(permissions)) = (blocks.get(1), self.permissions()) else {
            return;
        };
        let switches = self.switches(*block);
        for (at, name) in MAY.iter().enumerate() {
            let above = switches[at].1;
            let title = Rect::new(above.x, block.y, above.width, LINE);
            // Running a folder is going into it.
            let name = if self.folder && *name == "Execute" {
                "Enter"
            } else {
                name
            };
            let name = tr(language, name);
            over(
                scene,
                name,
                title,
                TEXT_SIZE,
                palette.text_muted,
                TextAlignment::Start,
            );
        }
        for (at, name) in WHO.iter().enumerate() {
            let line = Rect::new(
                block.x,
                block.y + (at as f32 + 1.0) * LINE,
                LABEL_WIDTH,
                LINE,
            );
            let name = tr(language, name);
            over(
                scene,
                name,
                line,
                TEXT_SIZE,
                palette.text_muted,
                TextAlignment::Start,
            );
        }
        let choice = ChoiceColors::resolve(palette);
        for (bit, cell) in switches {
            let on = permissions & bit != 0;
            let square = Rect::new(cell.x, cell.y + (LINE - BOX) * 0.5, BOX, BOX);
            let fill = match (on, self.may_change()) {
                (true, true) => choice.selected,
                (true, false) => palette.border,
                (false, _) => palette.surface_raised,
            };
            let mut shape = RoundedRect::new(square, CornerRadii::all(4.0), fill);
            shape.border = Some(Border {
                width: 1.0,
                color: if hovered == Some(bit) {
                    palette.text
                } else {
                    palette.border
                },
            });
            scene.overlays.push(shape);
            if on {
                super::scene::over_glyph(scene, "\u{f00c}", square, 10.0, choice.ink);
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in super::super) fn one(permissions: u32, mine: bool) -> Properties {
        Properties {
            paths: vec!["/a/x".into()],
            name: "x".into(),
            place: "/a".into(),
            folder: false,
            fixed: false,
            details: Some(Details {
                kind: Some("Text".into()),
                modified: None,
                created: None,
                permissions: Some(permissions),
                mine,
            }),
            totals: Totals::default(),
        }
    }

    #[test]
    fn the_switches_are_the_nine_bits_in_the_order_they_are_read() {
        let properties = one(0o640, true);
        let block = Rect::new(10.0, 20.0, 420.0, LINE * 4.0);
        let switches = properties.switches(block);
        let bits: Vec<u32> = switches.iter().map(|(bit, _)| *bit).collect();
        assert_eq!(bits.iter().sum::<u32>(), 0o777);
        assert_eq!(bits[..4], [0o400, 0o200, 0o100, 0o040]);
        let last = switches[8].1;
        assert!(last.x + last.width <= block.x + block.width + 0.5);
        assert!(last.y + last.height <= block.y + block.height + 0.5);
    }

    #[test]
    fn a_size_says_when_it_is_still_being_counted_and_when_it_is_not_all() {
        let mut properties = one(0o644, true);
        let mut size = |totals| {
            properties.totals = totals;
            properties.size(Language::En)
        };
        let counted = Totals {
            bytes: 2048,
            inside: 3,
            partial: false,
            done: true,
        };
        assert_eq!(size(counted), "2.0 KiB \u{b7} 3 items");
        let done = false;
        assert_eq!(
            size(Totals { done, ..counted }),
            "2.0 KiB \u{b7} 3 items\u{2026}"
        );
        let partial = true;
        assert_eq!(
            size(Totals { partial, ..counted }),
            "2.0 KiB \u{b7} 3 items+"
        );
    }

    #[test]
    fn only_the_owner_changes_who_may_do_what_and_never_in_the_trash() {
        assert!(one(0o644, true).may_change());
        assert!(!one(0o644, false).may_change());
        let fixed = Properties {
            fixed: true,
            ..one(0o644, true)
        };
        assert!(!fixed.may_change());
    }
}
