//! Pure geometry and drawing for the theme chooser.
//!
//! Every card is painted in the palette it offers, not in the current one. A chooser that drew
//! all its options in today's colours would be asking the user to pick a name rather than a look.

use crate::runtime::overlay::editor;
use crate::runtime::overlay::{OverlayScene, OverlayText};
use crate::shared::ui::role;
use crate::shared::ui::{
    Border, Color, CornerRadii, Field, FieldLead, FontStack, GridWindow, LineMetrics, Modal, Rect,
    RoundedRect, TextAlignment, TextConstraint, TextCursorMap, TextInput, TextOverflow, TextStyle,
    field,
};
use crate::theme::{CatalogueTheme, Theme};

const MAX_COLUMNS: usize = 3;
const MAX_ROWS: usize = 2;
const MIN_CARD_WIDTH: f32 = 120.0;
const OUTPUT_MARGIN: f32 = 8.0;

/// The gap between two cards, and between a card's dots and its name. One distance, so a theme's
/// name is no further from its own swatches than from the card beside it.
const CARD_GAP: f32 = 6.0;
/// A card is the thing somebody chose the size of. This used to run the other way round — a cell
/// of 160 with the card derived from it — which disagreed with the vertical axis below, where the
/// card is the measurement and the cell follows. The number is unchanged: 154 is what 160 gave.
const CARD_WIDTH: f32 = 154.0;
/// What one more column costs, which is a card and the gap before it.
const CELL_WIDTH: f32 = CARD_WIDTH + CARD_GAP;
/// Room above the dots and below the name.
const CARD_PADDING_Y: f32 = 8.0;
/// One palette swatch, drawn as a filled dot from the icon font rather than as a rectangle: four
/// circles read as a palette, four squares read as a chart.
const DOT_SIZE: f32 = Theme::DEFAULT.metrics.typography.glyph.lg;
const DOT_GAP: f32 = 6.0;
const NAME_SIZE: f32 = 14.0;
const NAME_LINE_HEIGHT: f32 = NAME_SIZE + 4.0;
const CARD_HEIGHT: f32 = CARD_PADDING_Y * 2.0 + DOT_SIZE + CARD_GAP + NAME_LINE_HEIGHT;
const CELL_HEIGHT: f32 = CARD_HEIGHT + CARD_GAP;
const CARD_RADIUS: f32 = Theme::DEFAULT.metrics.radius.lg;
const CARD_BORDER: f32 = Theme::DEFAULT.metrics.border.medium;

const PANEL_PADDING: f32 = 12.0;
/// As many cells as there are, less the gap the last one does not need.
///
/// A grid of three cards has two gaps in it, not three. Counted as three whole cells, the panel
/// came out one gap wider than its cards, and since the cards start at the left padding the slack
/// all landed on the right: twelve pixels of padding on one side and eighteen on the other, top
/// and bottom the same. Nobody chose that; it fell out of counting the trailing gap.
const GRID_WIDTH: f32 = MAX_COLUMNS as f32 * CELL_WIDTH - CARD_GAP;
const GRID_HEIGHT: f32 = MAX_ROWS as f32 * CELL_HEIGHT - CARD_GAP;
/// The search field, and the height of the chips beside it.
const FIELD_HEIGHT: f32 = field::HEIGHT;
/// Between the header row and the grid under it.
const ROW_GAP: f32 = 12.0;
const PANEL_WIDTH: f32 = GRID_WIDTH + PANEL_PADDING * 2.0;
const PANEL_HEIGHT: f32 = PANEL_PADDING + FIELD_HEIGHT + ROW_GAP + GRID_HEIGHT + PANEL_PADDING;
const PANEL_RADIUS: f32 = Theme::DEFAULT.metrics.radius.xl;

/// A variant chip. Square, and as tall as the field it sits beside.
const CHIP_SIZE: f32 = FIELD_HEIGHT;
const CHIP_RADIUS: f32 = Theme::DEFAULT.metrics.radius.lg;
const CHIP_GAP: f32 = 12.0;
const CHIP_GLYPH_SIZE: f32 = Theme::DEFAULT.metrics.typography.glyph.md;

/// A filled circle from the icon font.
const DOT_GLYPH: &str = "\u{F111}";
const MAGNIFIER_GLYPH: &str = "\u{F002}";

/// Which themes the chooser is showing.
///
/// Dark and light are worth separating because they are not really alternatives to each other:
/// someone picking a theme has almost always already decided which of the two they want, and
/// scrolling past seven of the wrong kind to compare two of the right kind is the whole problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Variant {
    Dark,
    Light,
}

impl Variant {
    /// The two chips, in the order they are offered. There is no "everything" chip: nothing
    /// pressed already means everything, and a button whose only job is to un-press the others
    /// is a button that exists because the others could not be un-pressed.
    pub(crate) const ALL: [Self; 2] = [Self::Dark, Self::Light];

    /// The mark on this chip: a moon for the dark themes, a sun for the light ones.
    pub(crate) const fn glyph(self) -> &'static str {
        match self {
            Self::Dark => "\u{F4EE}",
            Self::Light => "\u{F185}",
        }
    }

    /// Which variant a theme is, decided by whether its own backdrop is dark.
    pub(crate) fn of(theme: &CatalogueTheme) -> Self {
        if theme.is_dark() {
            Self::Dark
        } else {
            Self::Light
        }
    }
}

/// Whether a theme belongs in a view narrowed to `variants`.
///
/// An empty set admits everything. Pressing every chip and pressing none therefore show the same
/// gallery, which is the honest answer: both mean "no variant has been ruled out".
pub(crate) fn admits(variants: &[Variant], theme: &CatalogueTheme) -> bool {
    variants.is_empty() || variants.contains(&Variant::of(theme))
}

/// The chooser's geometry for one surface size.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Layout {
    pub panel: Rect,
    pub(crate) window: GridWindow,
    card_width: f32,
    card_height: f32,
}

impl Layout {
    /// Fixed rather than fitted to how many themes there are.
    ///
    /// The chooser holds a known set, and a panel that shrank when a variant filter narrowed it
    /// would resize under the pointer at the exact moment someone is comparing two of them.
    pub(crate) fn centered(width: i32, height: i32) -> Self {
        let output_width = width.max(0) as f32;
        let output_height = height.max(0) as f32;
        let panel_width = PANEL_WIDTH.min((output_width - OUTPUT_MARGIN * 2.0).max(0.0));
        let panel_height = PANEL_HEIGHT.min((output_height - OUTPUT_MARGIN * 2.0).max(0.0));
        let panel = Rect::centered(output_width, output_height, panel_width, panel_height);
        let content_width = (panel.width - PANEL_PADDING * 2.0).max(0.0);
        let columns = (((content_width + CARD_GAP) / (MIN_CARD_WIDTH + CARD_GAP)).floor() as usize)
            .clamp(1, MAX_COLUMNS);
        let grid_height = (panel.height - PANEL_PADDING * 2.0 - FIELD_HEIGHT - ROW_GAP).max(0.0);
        let rows = (((grid_height + CARD_GAP) / CELL_HEIGHT).floor() as usize).clamp(1, MAX_ROWS);
        // The gap the last column does not need is added back before dividing, which is the same
        // shape the column count above is fitted with.
        let card_width =
            ((content_width + CARD_GAP) / columns as f32 - CARD_GAP).clamp(0.0, CARD_WIDTH);
        let card_height = ((grid_height - CARD_GAP * rows.saturating_sub(1) as f32) / rows as f32)
            .clamp(0.0, CARD_HEIGHT);
        Self {
            panel,
            window: GridWindow::new(columns, rows),
            card_width,
            card_height,
        }
    }

    /// The row across the top, holding the search field and the variant chips.
    pub(crate) fn header(self) -> Rect {
        Rect::new(
            self.panel.x + PANEL_PADDING,
            self.panel.y + PANEL_PADDING,
            self.panel.width - PANEL_PADDING * 2.0,
            FIELD_HEIGHT,
        )
    }

    /// One card by its slot on screen — never by its place in the whole list.
    pub(crate) fn card(self, slot: usize) -> Rect {
        let column = (slot % self.window.columns) as f32;
        let row = (slot / self.window.columns) as f32;
        let grid_top = self.panel.y + PANEL_PADDING + FIELD_HEIGHT + ROW_GAP;
        Rect::new(
            self.panel.x + PANEL_PADDING + column * (self.card_width + CARD_GAP),
            grid_top + row * (self.card_height + CARD_GAP),
            self.card_width,
            self.card_height,
        )
    }

    /// Which themes are on screen, given how far the grid is scrolled.
    pub(crate) fn visible_indices(self, count: usize, scroll: usize) -> std::ops::Range<usize> {
        // Clamped rather than trusted. A scroll past the end would otherwise produce a range that
        // starts after it finishes, which yields nothing when iterated but reports a start nobody
        // can use — and callers that read `.start` to label a slot would read a lie.
        self.window.visible(count, scroll)
    }

    pub(crate) fn card_at(self, x: f32, y: f32, count: usize, scroll: usize) -> Option<usize> {
        self.visible_indices(count, scroll)
            .enumerate()
            .find_map(|(slot, index)| self.card(slot).contains(x, y).then_some(index))
    }

    /// A variant chip, laid out right to left from the header's own right edge.
    pub(crate) fn filter(self, index: usize) -> Rect {
        let header = self.header();
        let from_right = Variant::ALL.len().saturating_sub(index + 1) as f32;
        Rect::new(
            header.x + header.width - CHIP_SIZE - from_right * (CHIP_SIZE + CHIP_GAP),
            header.y,
            CHIP_SIZE,
            CHIP_SIZE,
        )
    }

    pub(crate) fn filter_at(self, x: f32, y: f32) -> Option<usize> {
        (0..Variant::ALL.len()).find(|index| self.filter(*index).contains(x, y))
    }

    /// What is left of the header once the chips have taken their side.
    pub(crate) fn search_field(self) -> Rect {
        let header = self.header();
        let count = Variant::ALL.len() as f32;
        let chips = count * CHIP_SIZE + (count - 1.0) * CHIP_GAP + CHIP_GAP;
        Rect::new(
            header.x,
            header.y,
            (header.width - chips).max(0.0),
            FIELD_HEIGHT,
        )
    }

    /// The shell's field, placed in that rect: the chooser decides how wide it is and the shared
    /// definition decides everything else about it.
    pub(crate) fn search_input(self, focused: bool) -> Field {
        Field::new(self.search_field(), FieldLead::Icon).focused(focused)
    }
}

/// Draws the chooser.
pub(crate) struct View<'a> {
    pub themes: &'a [CatalogueTheme],
    pub selected: usize,
    pub hovered: Option<usize>,
    pub hovered_chip: Option<usize>,
    /// The first row of the grid on screen.
    pub scroll: usize,
    /// Which variants the chips admit. Empty means every one of them.
    pub variants: &'a [Variant],
    /// The theme already in force, which the chooser marks so you can see where you started.
    pub applied: &'a CatalogueTheme,
    pub query: &'a TextInput,
    pub line_metrics: Option<LineMetrics>,
    pub cursor_map: Option<&'a TextCursorMap>,
    pub caret_visible: bool,
    pub current: &'a Theme,
    pub language: crate::shared::i18n::Language,
    pub field_focused: bool,
    pub width: i32,
    pub height: i32,
}

pub(crate) fn compose(view: View<'_>) -> OverlayScene {
    let View {
        themes,
        selected,
        hovered,
        current,
        ..
    } = view;
    let layout = Layout::centered(view.width, view.height);
    let mut scene = OverlayScene::default();

    // Under the panel and before anything else: the wash is what parts a floating panel from the
    // desktop behind it, and it dims in the shell's one scrim role rather than in one of its own.
    scene.shapes.push(Modal::backdrop(
        Rect::new(0.0, 0.0, view.width as f32, view.height as f32),
        &current.palette,
    ));
    // The panel itself uses the theme in force, so the chooser sits in the shell it belongs to.
    // Its floor, not its cards' rung: this is the deepest surface on the screen.
    scene.shapes.push(RoundedRect::new(
        layout.panel,
        CornerRadii::all(PANEL_RADIUS),
        current.palette.background,
    ));
    append_search_field(&mut scene, layout, &view);
    for (index, chip) in Variant::ALL.iter().enumerate() {
        let bounds = layout.filter(index);
        let active = view.variants.contains(chip);
        // Hover outranks the pressed state: the pointer is the more recent statement, and a
        // pressed chip that ignored it would read as one you cannot press again to turn off.
        let hovered_chip = view.hovered_chip == Some(index);
        scene.shapes.push(RoundedRect::new(
            bounds,
            CornerRadii::all(CHIP_RADIUS),
            if hovered_chip {
                current.palette.secondary
            } else if active {
                current.palette.primary
            } else {
                current.palette.surface
            },
        ));
        scene.text.push(glyph(
            chip.glyph(),
            bounds,
            bounds.y + CHIP_SIZE * 0.5 + CHIP_GLYPH_SIZE * 0.35,
            CHIP_GLYPH_SIZE,
            if hovered_chip || active {
                current.palette.on_accent
            } else {
                current.palette.text
            },
        ));
    }

    if themes.is_empty() {
        scene.text.push(centered(
            crate::shared::i18n::tr(view.language, "No Themes"),
            layout.panel,
            // The baseline sits below the visual middle by the same optical share every other
            // centered line in the shell uses, so the text reads centered rather than high.
            layout.panel.y + layout.panel.height * 0.5 + NAME_SIZE * 0.35,
            NAME_SIZE,
            current.palette.text_muted,
        ));
        return scene;
    }

    for (slot, index) in layout
        .visible_indices(themes.len(), view.scroll)
        .enumerate()
    {
        let theme = &themes[index];
        draw_card(
            &mut scene,
            layout.card(slot),
            theme,
            CardState {
                selected: index == selected,
                hovered: hovered == Some(index),
                // By stored name, not by value: two entries can paint identically and still be
                // two entries, and the mark belongs on the one actually in force.
                applied: theme.key() == view.applied.key(),
            },
            current,
        );
    }
    scene
}

/// Which of the three things a card can be saying about itself.
#[derive(Debug, Clone, Copy)]
struct CardState {
    selected: bool,
    hovered: bool,
    applied: bool,
}

/// One card, painted in the palette it offers.
fn draw_card(
    scene: &mut OverlayScene,
    bounds: Rect,
    theme: &CatalogueTheme,
    state: CardState,
    current: &Theme,
) {
    let palette = theme.palette();
    // The card wears the rung a card sits on in the theme it is offering — not that theme's
    // floor. Seeing the tone a notification or a row would have is more use than seeing the
    // backdrop, which is mostly hidden behind everything else anyway.
    let mut card = RoundedRect::new(bounds, CornerRadii::all(CARD_RADIUS), palette.surface);
    // The ring is drawn in the CURRENT theme's roles, never the offered one's: it says where you
    // are in the chooser, which is a fact about the chooser rather than about the palette. Drawn
    // in the offered palette it would be invisible on exactly the themes that need it most.
    let ring = if state.hovered {
        Some(current.palette.secondary)
    } else if state.selected {
        Some(current.palette.primary)
    } else if state.applied {
        Some(current.palette.info)
    } else {
        None
    };
    card.border = ring.map(|color| Border {
        width: CARD_BORDER,
        color,
    });
    scene.shapes.push(card);

    // The four accents a palette is recognised by. Its background is not among them: two themes
    // can share a backdrop and still look nothing alike, and it is these that say which is which.
    let dots = [
        palette.primary,
        palette.secondary,
        palette.info,
        palette.warning,
    ];
    let row_width = dots.len() as f32 * DOT_SIZE + (dots.len() - 1) as f32 * DOT_GAP;
    let row_x = bounds.x + (bounds.width - row_width) * 0.5;
    for (slot, dot) in dots.into_iter().enumerate() {
        let cell = Rect::new(
            row_x + slot as f32 * (DOT_SIZE + DOT_GAP),
            bounds.y + CARD_PADDING_Y,
            DOT_SIZE,
            DOT_SIZE,
        );
        scene.text.push(glyph(
            DOT_GLYPH,
            cell,
            cell.y + DOT_SIZE * 0.5 + DOT_SIZE * 0.35,
            DOT_SIZE,
            dot,
        ));
    }

    // The name reads in the offered palette's own text colour, which is the one honest preview of
    // whether that theme is legible at all.
    scene.text.push(centered(
        theme.label(),
        bounds,
        bounds.y + CARD_PADDING_Y + DOT_SIZE + CARD_GAP + NAME_SIZE,
        NAME_SIZE,
        palette.text,
    ));
}

/// Draws the search field: its well, its magnifier, and either the prompt or what was typed.
///
/// The caret rides the measured text rather than an assumed advance, so it needs the cursor map
/// fed back from the last frame. Before that arrives the field still draws — with no caret —
/// rather than leaving a hole where the control should be.
fn append_search_field(scene: &mut OverlayScene, layout: Layout, view: &View<'_>) {
    let palette = &view.current.palette;
    let input = layout.search_input(view.field_focused);
    scene.shapes.push(input.rounded_rect(palette));
    scene.text.push(OverlayText::new(
        MAGNIFIER_GLYPH,
        input
            .icon_origin()
            .expect("the chooser's field keeps a slot for its magnifier"),
        TextStyle::new(FontStack::SYMBOLS, field::ICON_SIZE, palette.text_muted),
    ));

    let Some(metrics) = view.line_metrics else {
        return;
    };
    editor::compose(
        scene,
        editor::Editor {
            viewport: input.viewport(metrics),
            query: view.query,
            cursor_map: view.cursor_map,
            caret_visible: view.caret_visible,
            placeholder: crate::shared::i18n::tr(view.language, "Search..."),
            size: field::TEXT_SIZE,
            colors: editor::EditorColors {
                text: palette.text,
                placeholder: palette.text_muted,
                selection: palette.primary,
                selected_text: role::on_accent_fill(palette),
                caret: palette.text,
            },
        },
    );
}

/// A mark from the icon font, centered in `within`.
fn glyph(content: &str, within: Rect, baseline: f32, size: f32, color: Color) -> OverlayText {
    OverlayText {
        content: content.to_owned(),
        baseline: (within.x, baseline),
        style: TextStyle::new(FontStack::SYMBOLS, size, color),
        constraint: Some(TextConstraint {
            maximum_width: within.width,
            maximum_lines: 1,
            alignment: TextAlignment::Center,
            overflow: TextOverflow::Clip,
        }),
        tints: Vec::new(),
    }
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
        tints: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::ui::CursorStop;

    /// The built-in catalogue, which is what a chooser lists when nothing else is installed.
    fn catalogue() -> Vec<CatalogueTheme> {
        crate::theme::Catalogue::built_in().themes().to_vec()
    }

    /// The chooser as it opens: nothing typed, no variant ruled out.
    fn view<'a>(
        themes: &'a [CatalogueTheme],
        current: &'a Theme,
        query: &'a TextInput,
    ) -> View<'a> {
        View {
            themes,
            selected: 0,
            hovered: None,
            hovered_chip: None,
            scroll: 0,
            variants: &[],
            applied: &themes[0],
            query,
            line_metrics: None,
            cursor_map: None,
            caret_visible: false,
            current,
            language: crate::shared::i18n::Language::En,
            field_focused: true,
            width: 1920,
            height: 1080,
        }
    }

    #[test]
    fn the_panel_is_exactly_its_grid_plus_its_header_and_padding() {
        let layout = Layout::centered(1920, 1080);

        assert_eq!(layout.panel.width, PANEL_WIDTH, "nothing was clamped away");
        assert_eq!(layout.panel.height, PANEL_HEIGHT);
        // Measured, not restated. Every assertion here used to compare a value against the
        // constant it had just been computed from — `GRID_WIDTH` against `PANEL_WIDTH` less its
        // padding, which is how `GRID_WIDTH` is defined — so both sides moved together and the
        // "slack" the comment warned about was the one thing it could not see. There was six
        // pixels of it on the right and below, and no test noticed.
        let first = layout.card(0);
        let last = layout.card(layout.window.capacity() - 1);
        assert_eq!(
            (first.width, first.height),
            (CARD_WIDTH, CARD_HEIGHT),
            "a full-size output gets the card as designed, with nothing clamped away"
        );
        assert_eq!(
            first.x - layout.panel.x,
            PANEL_PADDING,
            "the grid starts one padding in"
        );
        assert_eq!(
            layout.panel.x + layout.panel.width - (last.x + last.width),
            PANEL_PADDING,
            "and ends one padding from the other edge, not a gap further"
        );
        assert_eq!(
            layout.panel.y + layout.panel.height - (last.y + last.height),
            PANEL_PADDING,
            "the same below the last row"
        );
    }

    #[test]
    fn the_grid_wraps_at_three_columns_without_overlapping() {
        let layout = Layout::centered(1920, 1080);

        for index in 0..layout.window.capacity() {
            let card = layout.card(index);
            assert!(card.x >= layout.panel.x);
            assert!(card.x + card.width <= layout.panel.x + layout.panel.width);
            assert!(card.y + card.height <= layout.panel.y + layout.panel.height);
        }
        // The fourth card starts a new row directly under the first.
        assert_eq!(layout.card(3).x, layout.card(0).x);
        assert!(layout.card(3).y > layout.card(0).y);
    }

    #[test]
    fn hit_testing_matches_the_drawn_cards() {
        let layout = Layout::centered(1920, 1080);
        let count = layout.window.capacity();

        for index in 0..count {
            let card = layout.card(index);
            assert_eq!(
                layout.card_at(card.x + 1.0, card.y + 1.0, count, 0),
                Some(index)
            );
        }
        assert_eq!(layout.card_at(0.0, 0.0, count, 0), None);
    }

    #[test]
    fn chips_hold_the_far_side_of_the_header_and_leave_the_field_the_rest() {
        let layout = Layout::centered(1920, 1080);
        let header = layout.header();
        let last = layout.filter(Variant::ALL.len() - 1);

        assert_eq!(last.x + last.width, header.x + header.width);
        assert_eq!(last.width, CHIP_SIZE);
        assert_eq!(last.height, CHIP_SIZE);
        // The field takes what is left and never reaches the first chip.
        let field = layout.search_field();
        assert!(field.x + field.width <= layout.filter(0).x);
    }

    #[test]
    fn the_choosers_field_is_the_shells_one_field() {
        // Not a lookalike built from the same numbers: the height, the pill, the size the text is
        // set in and the tone the well takes all come from `shared::ui::field`, so this panel
        // cannot drift away from the other three without failing here.
        let themes = catalogue();
        let query = TextInput::default();
        let mut view = view(&themes, &Theme::DEFAULT, &query);
        view.line_metrics = Some(LineMetrics {
            ascender: 16.0,
            descender: -4.0,
            line_height: 20.0,
        });
        let input = Layout::centered(1920, 1080).search_input(true);
        let scene = compose(view);
        let well = scene
            .shapes
            .iter()
            .find(|shape| shape.bounds == input.bounds)
            .expect("the field's own well");

        assert_eq!(input.bounds.height, field::HEIGHT);
        assert_eq!(well.radii, CornerRadii::all(field::RADIUS));
        assert_eq!(well.border, None);
        assert_eq!(well.fill, field::fill(true, &Theme::DEFAULT.palette));
        assert_eq!(scene.clipped_text[0].style.size, field::TEXT_SIZE);
    }

    #[test]
    fn the_chooser_dims_the_screen_in_the_shells_one_scrim_role() {
        // The chooser drew straight onto the desktop before this, so its panel had nothing behind
        // it to stand against. The wash it stands on now is the shell's, not one of its own.
        const SURFACE: Rect = Rect::new(0.0, 0.0, 1920.0, 1080.0);
        let query = TextInput::default();
        let themes = catalogue();

        for entry in &themes {
            let current = entry.theme();
            let scene = compose(view(&themes, &current, &query));

            assert_eq!(
                scene.shapes[0],
                Modal::backdrop(SURFACE, &current.palette),
                "{}",
                entry.key()
            );
            assert_eq!(
                scene.shapes[0].fill,
                current.palette.scrim,
                "{}",
                entry.key()
            );
        }
    }

    #[test]
    fn every_card_is_painted_in_the_palette_it_offers() {
        let query = TextInput::default();
        let scene = compose(view(&catalogue(), &Theme::DEFAULT, &query));

        // A chooser that drew every option in today's colours would be asking the user to pick a
        // name rather than a look. Only the first page is drawn, so only those are asserted.
        let fills: Vec<_> = scene.shapes.iter().map(|shape| shape.fill).collect();
        let capacity = Layout::centered(1920, 1080).window.capacity();
        for theme in catalogue().iter().take(capacity) {
            assert!(
                fills.contains(&theme.palette().surface),
                "{} is drawn in its own surface",
                theme.key()
            );
        }
    }

    #[test]
    fn a_label_reads_in_its_own_palettes_text_colour() {
        let query = TextInput::default();
        let scene = compose(view(&catalogue(), &Theme::DEFAULT, &query));

        let inks: Vec<_> = scene.text.iter().map(|text| text.style.color).collect();
        let capacity = Layout::centered(1920, 1080).window.capacity();
        for theme in catalogue().iter().take(capacity) {
            assert!(
                inks.contains(&theme.palette().text),
                "{} names itself in its own text colour",
                theme.key()
            );
        }
    }

    #[test]
    fn a_variant_is_decided_by_the_themes_own_backdrop() {
        for theme in &catalogue() {
            let expected = if theme.is_dark() {
                Variant::Dark
            } else {
                Variant::Light
            };
            assert_eq!(Variant::of(theme), expected);
        }
    }

    #[test]
    fn an_empty_variant_set_admits_everything_and_so_does_a_full_one() {
        for theme in &catalogue() {
            assert!(admits(&[], theme));
            assert!(admits(&Variant::ALL, theme));
            assert_eq!(admits(&[Variant::Dark], theme), theme.is_dark());
            assert_eq!(admits(&[Variant::Light], theme), !theme.is_dark());
        }
    }

    #[test]
    fn the_grid_scrolls_far_enough_to_reach_every_theme() {
        let layout = Layout::centered(1920, 1080);
        let count = catalogue().len();

        // Thirteen themes into six slots: without a scroll the last seven could be selected but
        // never seen. The furthest scroll must reach the final one.
        assert!(count > layout.window.capacity());
        let max_scroll = layout.window.max_scroll(count);
        let last = layout.visible_indices(count, max_scroll);
        assert!(last.contains(&(count - 1)));
        // And it stops there rather than scrolling into blank rows beneath.
        assert_eq!(
            layout.visible_indices(count, max_scroll + 5).start,
            layout.visible_indices(count, max_scroll + 5).end
        );
    }

    #[test]
    fn revealing_a_theme_moves_the_grid_as_little_as_it_can() {
        let window = Layout::centered(1920, 1080).window;
        let page = window.capacity();
        // Already on screen: nothing moves.
        assert_eq!(window.reveal(0, 0), 0);
        assert_eq!(window.reveal(0, page - 1), 0);
        // One row past the bottom scrolls by exactly one row.
        assert_eq!(window.reveal(0, page), 1);
        // Above the view, the theme's own row becomes the first.
        assert_eq!(window.reveal(3, 0), 0);
    }

    #[test]
    fn a_small_output_reflows_cards_and_keeps_them_inside_the_panel() {
        let layout = Layout::centered(320, 240);

        assert!(layout.window.columns < MAX_COLUMNS);
        assert!(layout.panel.x >= 0.0 && layout.panel.y >= 0.0);
        assert!(layout.panel.x + layout.panel.width <= 320.0);
        assert!(layout.panel.y + layout.panel.height <= 240.0);
        for slot in 0..layout.window.capacity() {
            let card = layout.card(slot);
            assert!(card.x >= layout.panel.x);
            assert!(card.y >= layout.panel.y);
            assert!(card.x + card.width <= layout.panel.x + layout.panel.width);
            assert!(card.y + card.height <= layout.panel.y + layout.panel.height);
        }
    }

    #[test]
    fn the_two_chips_wear_different_marks() {
        assert_ne!(Variant::Dark.glyph(), Variant::Light.glyph());
        assert!(!Variant::Dark.glyph().is_empty());
        assert!(!Variant::Light.glyph().is_empty());
    }

    #[test]
    fn shaped_search_draws_selection_and_caret_in_the_editor_layers() {
        let mut query = TextInput::default();
        query.insert("theme");
        query.apply(crate::shared::ui::EditAction::SelectAll);
        let map = TextCursorMap::from_shaped(
            query.revision(),
            query.text().len(),
            vec![
                CursorStop {
                    byte: 0,
                    strong_x: 0.0,
                    visual_left: 0,
                    visual_right: query.text().len(),
                },
                CursorStop {
                    byte: query.text().len(),
                    strong_x: 80.0,
                    visual_left: 0,
                    visual_right: query.text().len(),
                },
            ],
            vec![0, query.text().len()],
            Some(0..query.text().len()),
            vec![0.0..80.0],
        );
        let themes = catalogue();
        let mut view = view(&themes, &Theme::DEFAULT, &query);
        view.line_metrics = Some(LineMetrics {
            ascender: 15.0,
            descender: -4.0,
            line_height: 19.0,
        });
        view.cursor_map = Some(&map);
        view.caret_visible = true;

        let scene = compose(view);

        assert_eq!(scene.underlays.len(), 1);
        assert_eq!(scene.editor_overlays.len(), 1);
        assert_eq!(scene.clipped_text[0].content, "theme");
        assert_eq!(
            scene.text_cursor_map.unwrap().selection,
            Some(0..query.text().len())
        );
    }
}
