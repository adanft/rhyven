//! Pure geometry and drawing for the theme chooser.
//!
//! Every card is painted in the palette it offers, not in the current one. A chooser that drew
//! all its options in today's colours would be asking the user to pick a name rather than a look.

use crate::runtime::overlay::{OverlayScene, OverlayText};
use crate::shared::ui::{
    Border, Color, CornerRadii, FontStack, Rect, RoundedRect, TextAlignment, TextConstraint,
    TextOverflow, TextStyle,
};
use crate::theme::{Theme, ThemeId};

const CARD_WIDTH: f32 = 208.0;
const CARD_HEIGHT: f32 = 132.0;
const CARD_GAP: f32 = 14.0;
const CARD_RADIUS: f32 = 12.0;
const COLUMNS: usize = 3;
const PANEL_PADDING: f32 = 22.0;
const PANEL_RADIUS: f32 = 16.0;
const HEADER_HEIGHT: f32 = 42.0;

const TITLE_SIZE: f32 = 16.0;
const LABEL_SIZE: f32 = 13.0;
/// The swatch row inside a card: one chip per accent role, so a palette's character is visible
/// before it is applied rather than only its background.
const SWATCH_SIZE: f32 = 18.0;
const SWATCH_GAP: f32 = 6.0;
const SWATCH_RADIUS: f32 = 4.0;
const SELECTED_BORDER: f32 = 2.0;
/// The filter chips, sitting in the header beside the title.
const FILTER_WIDTH: f32 = 62.0;
const FILTER_HEIGHT: f32 = 24.0;
const FILTER_GAP: f32 = 6.0;

/// Which themes the chooser is showing.
///
/// Dark and light are worth separating because they are not really alternatives to each other:
/// someone picking a theme has almost always already decided which of the two they want, and
/// scrolling past seven of the wrong kind to compare two of the right kind is the whole problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Variant {
    All,
    Dark,
    Light,
}

impl Variant {
    pub(crate) const ALL: [Self; 3] = [Self::All, Self::Dark, Self::Light];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }

    /// Whether a theme belongs in this view.
    pub(crate) fn admits(self, theme: ThemeId) -> bool {
        match self {
            Self::All => true,
            Self::Dark => theme.is_dark(),
            Self::Light => !theme.is_dark(),
        }
    }
}

/// How many rows the grid needs for a given number of themes.
const fn rows(count: usize) -> usize {
    count.div_ceil(COLUMNS)
}

/// The chooser's geometry for one surface size.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Layout {
    pub panel: Rect,
}

impl Layout {
    pub(crate) fn centered(width: i32, height: i32, count: usize) -> Self {
        let rows = rows(count).max(1) as f32;
        let columns = COLUMNS.min(count.max(1)) as f32;
        let panel_width = CARD_WIDTH * columns + CARD_GAP * (columns - 1.0) + PANEL_PADDING * 2.0;
        let panel_height =
            HEADER_HEIGHT + CARD_HEIGHT * rows + CARD_GAP * (rows - 1.0) + PANEL_PADDING * 2.0;
        Self {
            panel: Rect::new(
                ((width as f32 - panel_width) * 0.5).max(0.0),
                ((height as f32 - panel_height) * 0.5).max(0.0),
                panel_width,
                panel_height,
            ),
        }
    }

    pub(crate) fn card(self, index: usize) -> Rect {
        let column = (index % COLUMNS) as f32;
        let row = (index / COLUMNS) as f32;
        Rect::new(
            self.panel.x + PANEL_PADDING + column * (CARD_WIDTH + CARD_GAP),
            self.panel.y + PANEL_PADDING + HEADER_HEIGHT + row * (CARD_HEIGHT + CARD_GAP),
            CARD_WIDTH,
            CARD_HEIGHT,
        )
    }

    pub(crate) fn card_at(self, x: f32, y: f32, count: usize) -> Option<usize> {
        (0..count).find(|index| self.card(*index).contains(x, y))
    }

    /// A filter chip, right-aligned in the header so the title keeps the left edge.
    pub(crate) fn filter(self, index: usize) -> Rect {
        let count = Variant::ALL.len() as f32;
        let row_width = FILTER_WIDTH * count + FILTER_GAP * (count - 1.0);
        Rect::new(
            self.panel.x + self.panel.width - PANEL_PADDING - row_width
                + index as f32 * (FILTER_WIDTH + FILTER_GAP),
            self.panel.y + PANEL_PADDING,
            FILTER_WIDTH,
            FILTER_HEIGHT,
        )
    }

    pub(crate) fn filter_at(self, x: f32, y: f32) -> Option<usize> {
        (0..Variant::ALL.len()).find(|index| self.filter(*index).contains(x, y))
    }
}

/// Draws the chooser.
pub(crate) fn compose(
    themes: &[ThemeId],
    selected: usize,
    hovered: Option<usize>,
    variant: Variant,
    current: &Theme,
    width: i32,
    height: i32,
) -> OverlayScene {
    let layout = Layout::centered(width, height, themes.len());
    let mut scene = OverlayScene::default();

    // The panel itself uses the theme in force, so the chooser sits in the shell it belongs to.
    scene.shapes.push(RoundedRect::new(
        layout.panel,
        CornerRadii::all(PANEL_RADIUS),
        current.palette.surface,
    ));
    scene.text.push(centered(
        "Theme",
        Rect::new(
            layout.panel.x,
            layout.panel.y + PANEL_PADDING,
            layout.panel.width,
            HEADER_HEIGHT,
        ),
        layout.panel.y + PANEL_PADDING + TITLE_SIZE,
        TITLE_SIZE,
        current.palette.text,
    ));

    for (index, chip) in Variant::ALL.iter().enumerate() {
        let bounds = layout.filter(index);
        let active = *chip == variant;
        scene.shapes.push(RoundedRect::new(
            bounds,
            CornerRadii::all(FILTER_HEIGHT * 0.5),
            if active {
                current.palette.primary
            } else {
                current.palette.surface_raised
            },
        ));
        scene.text.push(centered(
            chip.label(),
            bounds,
            bounds.y + FILTER_HEIGHT * 0.5 + LABEL_SIZE * 0.35,
            LABEL_SIZE,
            if active {
                current.palette.on_accent
            } else {
                current.palette.text_muted
            },
        ));
    }

    if themes.is_empty() {
        scene.text.push(centered(
            "No themes in this view",
            layout.panel,
            layout.panel.y + layout.panel.height * 0.5,
            LABEL_SIZE,
            current.palette.text_muted,
        ));
        return scene;
    }

    for (index, theme) in themes.iter().enumerate() {
        draw_card(
            &mut scene,
            layout.card(index),
            *theme,
            hovered.map_or(index == selected, |hovered| hovered == index),
            current,
        );
    }
    scene
}

/// One card, painted in the palette it offers.
fn draw_card(
    scene: &mut OverlayScene,
    bounds: Rect,
    theme: ThemeId,
    focused: bool,
    current: &Theme,
) {
    let palette = theme.palette();
    let mut card = RoundedRect::new(bounds, CornerRadii::all(CARD_RADIUS), palette.background);
    // The focus ring is drawn in the current theme's accent, not the offered one: it says "this
    // is where you are", which is a fact about the chooser rather than about the palette.
    card.border = Some(Border {
        width: if focused { SELECTED_BORDER } else { 1.0 },
        color: if focused {
            current.palette.primary
        } else {
            palette.border
        },
    });
    scene.shapes.push(card);

    // A row of accent chips: a palette's character lives in these, not in its backdrop.
    for (slot, chip) in [
        palette.primary,
        palette.secondary,
        palette.info,
        palette.success,
        palette.warning,
        palette.danger,
    ]
    .into_iter()
    .enumerate()
    {
        scene.shapes.push(RoundedRect::new(
            Rect::new(
                bounds.x + PANEL_PADDING * 0.6 + slot as f32 * (SWATCH_SIZE + SWATCH_GAP),
                bounds.y + PANEL_PADDING * 0.7,
                SWATCH_SIZE,
                SWATCH_SIZE,
            ),
            CornerRadii::all(SWATCH_RADIUS),
            chip,
        ));
    }

    // The label reads in the offered palette's own text colour, which is the one honest preview
    // of whether that theme is legible at all.
    scene.text.push(centered(
        theme.label(),
        bounds,
        bounds.y + CARD_HEIGHT - PANEL_PADDING * 0.9,
        LABEL_SIZE,
        palette.text,
    ));
}

fn centered(content: &str, within: Rect, baseline: f32, size: f32, color: Color) -> OverlayText {
    OverlayText {
        content: content.to_owned(),
        baseline: (within.x, baseline),
        style: TextStyle::new(FontStack::UI, size, color),
        constraint: Some(TextConstraint {
            maximum_width: within.width,
            maximum_lines: 1,
            alignment: TextAlignment::Center,
            overflow: TextOverflow::EndEllipsis,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grid_wraps_at_three_columns_without_overlapping() {
        let layout = Layout::centered(1920, 1080, 7);

        for index in 0..7 {
            let card = layout.card(index);
            assert!(card.x >= layout.panel.x);
            assert!(card.x + card.width <= layout.panel.x + layout.panel.width);
            assert!(card.y + card.height <= layout.panel.y + layout.panel.height);
        }
        // Fourth card starts a new row directly under the first.
        assert_eq!(layout.card(3).x, layout.card(0).x);
        assert!(layout.card(3).y > layout.card(0).y);
    }

    #[test]
    fn hit_testing_matches_the_drawn_cards() {
        let layout = Layout::centered(1920, 1080, ThemeId::ALL.len());

        for index in 0..ThemeId::ALL.len() {
            let card = layout.card(index);
            assert_eq!(
                layout.card_at(card.x + 1.0, card.y + 1.0, ThemeId::ALL.len()),
                Some(index)
            );
        }
        assert_eq!(layout.card_at(0.0, 0.0, ThemeId::ALL.len()), None);
    }

    #[test]
    fn every_card_is_painted_in_the_palette_it_offers() {
        let scene = compose(
            &ThemeId::ALL,
            0,
            None,
            Variant::All,
            &Theme::DEFAULT,
            1920,
            1080,
        );

        // Shape 0 is the panel; each card's own fill follows. A chooser that drew every option in
        // today's colours would be asking the user to pick a name rather than a look.
        let fills: Vec<_> = scene.shapes.iter().map(|shape| shape.fill).collect();
        for theme in ThemeId::ALL {
            assert!(
                fills.contains(&theme.palette().background),
                "{} is drawn in its own background",
                theme.key()
            );
        }
    }

    #[test]
    fn a_label_reads_in_its_own_palettes_text_colour() {
        let scene = compose(
            &ThemeId::ALL,
            0,
            None,
            Variant::All,
            &Theme::DEFAULT,
            1920,
            1080,
        );

        // The only honest preview of whether a theme is legible is its own ink on its own card.
        for theme in ThemeId::ALL {
            let label = scene
                .text
                .iter()
                .find(|text| text.content == theme.label())
                .expect("every theme is labelled");
            assert_eq!(label.style.color, theme.palette().text);
        }
    }

    #[test]
    fn each_variant_admits_only_its_own_kind() {
        for theme in ThemeId::ALL {
            assert!(Variant::All.admits(theme));
            assert_eq!(Variant::Dark.admits(theme), theme.is_dark());
            assert_eq!(Variant::Light.admits(theme), !theme.is_dark());
        }
        // Neither view is empty, so neither chip is a dead end.
        assert!(ThemeId::ALL.iter().any(|t| Variant::Dark.admits(*t)));
        assert!(ThemeId::ALL.iter().any(|t| Variant::Light.admits(*t)));
    }

    #[test]
    fn the_chips_sit_in_the_header_and_never_over_a_card() {
        let layout = Layout::centered(1920, 1080, ThemeId::ALL.len());

        for index in 0..Variant::ALL.len() {
            let chip = layout.filter(index);
            assert!(chip.x + chip.width <= layout.panel.x + layout.panel.width);
            // Above every card, so hit testing the two can never be ambiguous.
            assert!(chip.y + chip.height <= layout.card(0).y);
            assert_eq!(layout.filter_at(chip.x + 1.0, chip.y + 1.0), Some(index));
        }
        assert_eq!(layout.filter_at(0.0, 0.0), None);
    }

    #[test]
    fn the_active_chip_reads_differently_from_the_others() {
        let dark = compose(
            &ThemeId::ALL,
            0,
            None,
            Variant::Dark,
            &Theme::DEFAULT,
            1920,
            1080,
        );
        let all = compose(
            &ThemeId::ALL,
            0,
            None,
            Variant::All,
            &Theme::DEFAULT,
            1920,
            1080,
        );

        // Shapes 1..4 are the three chips, drawn before any card.
        assert_ne!(all.shapes[1].fill, dark.shapes[1].fill);
        assert_ne!(all.shapes[2].fill, dark.shapes[2].fill);
    }

    #[test]
    fn a_view_with_nothing_in_it_says_so() {
        let scene = compose(&[], 0, None, Variant::Light, &Theme::DEFAULT, 1920, 1080);

        assert!(
            scene
                .text
                .iter()
                .any(|text| text.content == "No themes in this view")
        );
    }

    #[test]
    fn a_small_screen_still_places_the_panel_on_it() {
        let layout = Layout::centered(320, 200, ThemeId::ALL.len());

        assert!(layout.panel.x >= 0.0);
        assert!(layout.panel.y >= 0.0);
    }
}
