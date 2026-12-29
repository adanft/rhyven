//! Drawing the lock screen from its model and its placement.
//!
//! The picture is drawn through a veil rather than under a wash. An overlay scene draws every
//! image after its shapes and its wash over every image, so a wallpaper dimmed by a wash would
//! take the portrait standing on it down to the same depth. Instead the floor is painted first
//! in the theme's own tone, the wallpaper is laid on it at the opacity the theme's scrim leaves,
//! and the portrait goes on at full strength. For a theme whose scrim is its floor at some alpha
//! — every dark theme this shell ships — that is the same pixels a wash would have made.
//!
//! Everything standing on the wallpaper is drawn in the layers after the images: the shapes go in
//! the scene's overlays and the words in the layer after those, which is where a modal already
//! puts words that have to clear a wash.

use super::layout::{Layout, TextAnchor};
use super::model::{Lockscreen, Phase};
use crate::runtime::overlay::{OverlayImage, OverlayScene, OverlayText};
use crate::shared::ui::field::{self, Field, FieldLead, MASK as MASK_DOT};
use crate::shared::ui::{
    Border, Color, CornerRadii, FontStack, Rect, RoundedRect, TextAlignment, TextConstraint,
    TextOverflow, TextStyle, Tint,
};
use crate::theme::{Metrics, Palette, Theme};

const METRICS: Metrics = Theme::DEFAULT.metrics;

/// The ring around the portrait, in the accent. The same edge the control center draws around
/// the same picture, at the width that fits a portrait this much larger.
const AVATAR_RING: f32 = 3.0;
/// The mark at the head of the empty field: the padlock the power menu draws on its lock tile.
const LOCK_GLYPH: &str = "\u{f456}";
/// The air between that mark and the words after it, inside the one run they share.
const LOCK_GLYPH_GAP: &str = "  ";
/// The width one dot is budgeted, as a share of the size it is set in.
///
/// A budget rather than a measurement, for the reason the bar's own per-character budget gives:
/// a scene is pure and has no rasterizer to ask. Deliberately generous because the two directions are not
/// equally bad. Under-budgeting lets a dot past the padding and into the capsule's curve; the
/// cost of over-budgeting is a few pixels of air at a row's ends that nobody can see, since the
/// row is centered and every dot in it looks like every other.
const MASK_DOT_WIDTH_RATIO: f32 = 0.9;
/// The word said over the field while a password is with the checker.
const CHECKING: &str = "Checking\u{2026}";
/// The line under the field while Caps Lock is on and nothing has gone wrong yet.
const CAPS_LOCK_ON: &str = "Caps Lock is on";
/// The initial's size as a share of the circle it sits in, when there is no picture.
const INITIAL_RATIO: f32 = 0.4;

/// Every colour the lock screen draws, resolved from one palette.
#[derive(Debug, Clone, Copy)]
struct Colors {
    floor: Color,
    /// How much of the wallpaper the veil lets through.
    wallpaper_opacity: f32,
    accent: Color,
    surface: Color,
    text: Color,
    muted: Color,
    /// The tone a mark wears when it labels rather than warns — the one the bar's window title
    /// draws its own mark in.
    info: Color,
    danger: Color,
    warning: Color,
}

impl Colors {
    fn resolve(palette: &Palette) -> Self {
        Self {
            floor: palette.background,
            wallpaper_opacity: (1.0 - palette.scrim.alpha).clamp(0.0, 1.0),
            accent: palette.primary,
            surface: field::fill(false, palette),
            text: palette.text,
            muted: palette.text_muted,
            info: palette.info,
            danger: palette.danger,
            warning: palette.warning,
        }
    }
}

/// Draws the lock screen for one output.
#[cfg(test)]
pub(crate) fn scene(model: &Lockscreen, layout: &Layout, theme: &Theme) -> OverlayScene {
    scene_in(model, layout, theme, crate::shared::i18n::Language::En)
}

/// Draws the lock screen for one output in `language`.
pub(crate) fn scene_in(
    model: &Lockscreen,
    layout: &Layout,
    theme: &Theme,
    language: crate::shared::i18n::Language,
) -> OverlayScene {
    let colors = Colors::resolve(&theme.palette);
    let mut scene = OverlayScene::default();

    scene.shapes.push(RoundedRect::new(
        layout.surface,
        CornerRadii::all(0.0),
        colors.floor,
    ));
    if let Some(wallpaper) = model.wallpaper() {
        scene.images.push(OverlayImage {
            source: wallpaper.to_path_buf(),
            pixels: None,
            bounds: layout.surface,
            corner_radius: 0.0,
            opacity: colors.wallpaper_opacity,
        });
    }

    draw_readings(&mut scene, model, layout, colors, language);
    draw_portrait(&mut scene, model, layout, colors);
    draw_field(&mut scene, model, layout, &theme.palette, language);
    draw_message(&mut scene, model, layout, colors, language);
    scene
}

fn draw_readings(
    scene: &mut OverlayScene,
    model: &Lockscreen,
    layout: &Layout,
    colors: Colors,
    language: crate::shared::i18n::Language,
) {
    if let Some(name) = model.layout() {
        scene.clipped_text.push(anchored(
            &crate::shared::i18n::format_layout_label(language, name),
            layout.layout_label,
            colors.text,
        ));
    }
    if !model.clock().is_empty() {
        scene
            .clipped_text
            .push(anchored(model.clock(), layout.clock, colors.text));
    }
    if !model.date().is_empty() {
        scene
            .clipped_text
            .push(anchored(model.date(), layout.date, colors.text));
    }
}

fn draw_portrait(scene: &mut OverlayScene, model: &Lockscreen, layout: &Layout, colors: Colors) {
    let bounds = layout.avatar;
    let radius = bounds.width * 0.5;
    // The ring is a stroke around the picture rather than a disc under it: the picture is drawn
    // in the image layer and the ring in the overlays after it, so a disc there would cover it.
    let mut ring = RoundedRect::new(
        Rect::new(
            bounds.x - AVATAR_RING,
            bounds.y - AVATAR_RING,
            bounds.width + AVATAR_RING * 2.0,
            bounds.height + AVATAR_RING * 2.0,
        ),
        CornerRadii::all(radius + AVATAR_RING),
        Color::TRANSPARENT,
    );
    ring.border = Some(Border {
        width: AVATAR_RING,
        color: colors.accent,
    });
    match model.avatar() {
        Some(avatar) => scene.images.push(OverlayImage {
            source: avatar.to_path_buf(),
            pixels: None,
            bounds,
            // A full corner radius on a square is a circle, which is how every other shell draws
            // a person rather than a picture.
            corner_radius: radius,
            opacity: 1.0,
        }),
        None => {
            // No picture is still a person: a filled circle with their initial on it, rather
            // than a ring around a hole.
            scene.overlays.push(RoundedRect::new(
                bounds,
                CornerRadii::all(radius),
                colors.surface,
            ));
            if let Some(initial) = model.user().chars().next() {
                let size = bounds.width * INITIAL_RATIO;
                scene.clipped_text.push(centered(
                    &initial.to_uppercase().to_string(),
                    bounds,
                    bounds.text_baseline(size),
                    size,
                    colors.text,
                ));
            }
        }
    }
    scene.overlays.push(ring);
}

fn draw_field(
    scene: &mut OverlayScene,
    model: &Lockscreen,
    layout: &Layout,
    palette: &Palette,
    language: crate::shared::i18n::Language,
) {
    let colors = Colors::resolve(palette);
    let bounds = layout.field;
    // The shell's field is a fill and nothing else, because it is a well sunk into a panel. This
    // one stands on a wallpaper with no panel under it, and a well needs an edge to be read as
    // one against a picture that could be any tone. The edge is the accent at the medium width:
    // the one control on this screen that takes typing, wearing the same tone as the ring around
    // the portrait above it.
    let mut well = Field::new(bounds, FieldLead::Plain).rounded_rect(palette);
    well.border = Some(Border {
        width: METRICS.border.medium,
        color: colors.accent,
    });
    scene.overlays.push(well);

    let baseline = bounds.text_baseline(field::TEXT_SIZE);
    match model.phase() {
        Phase::Checking(_) => scene.clipped_text.push(field_text(
            crate::shared::i18n::tr(language, CHECKING).to_owned(),
            bounds,
            baseline,
            colors.muted,
        )),
        _ if model.typed() > 0 => {
            let dots = visible_dots(model.typed(), usable_width(bounds), field::TEXT_SIZE);
            scene.clipped_text.push(field_text(
                MASK_DOT.repeat(dots),
                bounds,
                baseline,
                colors.text,
            ));
        }
        // The mark and the words are one run rather than three, so the renderer centers what it
        // actually shaped instead of a width this pure scene would have had to guess at. They
        // can share a run because the UI stack lists the symbol face second: the padlock is in
        // the private use area, no text face carries it, and the fallback that exists for
        // exactly this resolves it. The three tones ride along as tints, which are colour
        // attributes over byte ranges and carry no metrics — so wanting three colours costs the
        // line nothing it would not have paid in one.
        _ => scene
            .clipped_text
            .push(greeting(model.user(), bounds, baseline, colors, language)),
    }
}

/// How wide the field is inside the air it keeps at both ends.
///
/// Never the whole width. A capsule's ends curve away from its own box, so ink budgeted to the
/// box reaches the edge where there is no longer a field to hold it.
fn usable_width(bounds: Rect) -> f32 {
    Field::new(bounds, FieldLead::Plain)
        .layout()
        .text_bounds()
        .width
}

/// How many dots a row can show before it would reach the field's padding.
///
/// The row stops growing rather than scrolling, and the count stops being a readout of length.
/// Both are deliberate. Scrolling would be invisible: every dot looks like every other, so a row
/// that dropped its first dot to gain a last one would draw the same pixels. And a mask that
/// grows without bound tells anyone watching over a shoulder exactly how long the password is,
/// which a fixed row does not.
fn visible_dots(typed: usize, usable_width: f32, size: f32) -> usize {
    let dot = size * MASK_DOT_WIDTH_RATIO;
    if dot <= 0.0 || usable_width < dot {
        return 0;
    }
    typed.min((usable_width / dot) as usize)
}

/// The words in the empty field: a padlock, who is logged in, and their name.
///
/// Three tones on one line. The mark takes the informational tone it wears on the bar, the name
/// takes the accent the field's own edge and the portrait's ring wear, and the words between them
/// stay the muted tone of a label. They are one run and the tints are byte ranges into it, so the
/// line is shaped and centered once, as a whole, whatever it is coloured.
///
/// A name long enough to overrun the field takes the ellipsis, because it is last and the
/// overflow cuts from the end. That is the right half to lose: `Logged in as` is the same on
/// every machine and the name is the part its owner already knows — and the tint on what
/// survives holds, so a truncated name is still their colour.
fn greeting(
    user: &str,
    bounds: Rect,
    baseline: f32,
    colors: Colors,
    language: crate::shared::i18n::Language,
) -> OverlayText {
    let prefix = match language {
        crate::shared::i18n::Language::En => "Logged in as ",
        crate::shared::i18n::Language::Es => "Sesión de ",
    };
    let head = format!("{LOCK_GLYPH}{LOCK_GLYPH_GAP}{prefix}");
    let content = format!("{head}{user}");
    let mut text = field_text(content, bounds, baseline, colors.muted);
    text.tints = vec![
        Tint {
            start: 0,
            end: LOCK_GLYPH.len(),
            color: colors.info,
        },
        Tint {
            start: head.len(),
            end: head.len() + user.len(),
            color: colors.accent,
        },
    ];
    text
}

/// One line centered in the field, inside its padding, cut with an ellipsis rather than in half.
///
/// Every string the field draws goes through here, so none of them can be given the whole box by
/// forgetting the air at its ends — and the longest of them is the one a PAM module wrote.
fn field_text(content: String, bounds: Rect, baseline: f32, color: Color) -> OverlayText {
    let area = Field::new(bounds, FieldLead::Plain).layout().text_bounds();
    OverlayText {
        content,
        baseline: (area.x, baseline),
        style: TextStyle::new(FontStack::UI, field::TEXT_SIZE, color),
        constraint: Some(TextConstraint {
            maximum_width: area.width,
            maximum_lines: 1,
            alignment: TextAlignment::Center,
            overflow: TextOverflow::EndEllipsis,
        }),
        tints: Vec::new(),
    }
}

fn draw_message(
    scene: &mut OverlayScene,
    model: &Lockscreen,
    layout: &Layout,
    colors: Colors,
    language: crate::shared::i18n::Language,
) {
    let (content, color) = match model.failure() {
        Some(failure) => (
            crate::shared::i18n::tr_str(language, failure).unwrap_or(failure),
            colors.danger,
        ),
        None if model.caps_lock() => (
            crate::shared::i18n::tr(language, CAPS_LOCK_ON),
            colors.warning,
        ),
        None => return,
    };
    scene
        .clipped_text
        .push(anchored(content, layout.message, color));
}

/// One line on its anchor, in the UI face, cut with an ellipsis past its box.
fn anchored(content: &str, anchor: TextAnchor, color: Color) -> OverlayText {
    OverlayText {
        content: content.to_owned(),
        baseline: (anchor.bounds.x, anchor.baseline),
        style: TextStyle::new(FontStack::UI, anchor.size, color),
        constraint: Some(TextConstraint {
            maximum_width: anchor.bounds.width,
            maximum_lines: 1,
            alignment: anchor.alignment,
            overflow: TextOverflow::EndEllipsis,
        }),
        tints: Vec::new(),
    }
}

/// One line centered in a box, in the UI face, clipped past its edges.
fn centered(content: &str, within: Rect, baseline: f32, size: f32, color: Color) -> OverlayText {
    OverlayText {
        content: content.to_owned(),
        baseline: (within.x, baseline),
        style: TextStyle::new(FontStack::UI, size, color),
        constraint: Some(TextConstraint {
            maximum_width: within.width,
            maximum_lines: 1,
            alignment: TextAlignment::Center,
            overflow: TextOverflow::Clip,
        }),
        tints: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::lockscreen::model::Event;
    use crate::platform::pam::{Generation, Outcome};
    use std::path::PathBuf;

    const WIDTH: i32 = 1920;
    const HEIGHT: i32 = 1080;

    fn model(avatar: bool, wallpaper: bool) -> Lockscreen {
        let mut model = Lockscreen::new(
            "cachy",
            avatar.then(|| PathBuf::from("/var/lib/AccountsService/icons/cachy")),
            wallpaper.then(|| PathBuf::from("/home/cachy/wallpapers/eyes.png")),
        )
        .expect("a page for the password");
        model.handle(Event::Locked);
        model
    }

    fn draw(model: &Lockscreen) -> OverlayScene {
        scene(model, &Layout::for_surface(WIDTH, HEIGHT), &Theme::DEFAULT)
    }

    fn texts(scene: &OverlayScene) -> Vec<&str> {
        scene
            .clipped_text
            .iter()
            .map(|text| text.content.as_str())
            .collect()
    }

    fn text<'a>(scene: &'a OverlayScene, content: &str) -> &'a OverlayText {
        scene
            .clipped_text
            .iter()
            .find(|text| text.content == content)
            .unwrap_or_else(|| panic!("no run reading {content:?} in {:?}", texts(scene)))
    }

    #[test]
    fn the_wallpaper_is_laid_on_the_floor_through_the_themes_veil() {
        let scene = draw(&model(true, true));
        let palette = &Theme::DEFAULT.palette;
        let surface = Rect::new(0.0, 0.0, WIDTH as f32, HEIGHT as f32);

        // The floor first, whole, in the theme's own tone: it is what shows through the veil,
        // and what shows where the wallpaper has not decoded yet.
        assert_eq!(scene.shapes[0].bounds, surface);
        assert_eq!(scene.shapes[0].fill, palette.background);
        // Then the wallpaper over all of it, let through exactly as far as the scrim would have.
        let wallpaper = &scene.images[0];
        assert_eq!(wallpaper.bounds, surface);
        assert_eq!(wallpaper.corner_radius, 0.0);
        assert!((wallpaper.opacity - (1.0 - palette.scrim.alpha)).abs() < 0.0001);
        assert!(wallpaper.opacity < 1.0);
        // And the portrait after it, undimmed.
        assert_eq!(scene.images[1].opacity, 1.0);
        // No wash: a wash would have dimmed the portrait with the wallpaper.
        assert!(
            scene.overlays.iter().all(|shape| shape.bounds != surface),
            "a full-screen wash was drawn over the images"
        );
    }

    #[test]
    fn without_a_wallpaper_the_floor_alone_is_the_background() {
        let scene = draw(&model(true, false));

        assert_eq!(scene.shapes[0].fill, Theme::DEFAULT.palette.background);
        assert_eq!(scene.images.len(), 1, "only the portrait");
    }

    #[test]
    fn the_portrait_is_a_circle_with_an_accent_ring_around_it() {
        let scene = draw(&model(true, true));
        let layout = Layout::for_surface(WIDTH, HEIGHT);
        let portrait = &scene.images[1];

        assert_eq!(portrait.bounds, layout.avatar);
        assert_eq!(portrait.corner_radius, layout.avatar.width * 0.5);
        let ring = scene
            .overlays
            .iter()
            .find(|shape| shape.border.is_some() && shape.fill == Color::TRANSPARENT)
            .expect("a ring");
        assert_eq!(ring.border.unwrap().color, Theme::DEFAULT.palette.primary);
        // Around the picture, not over it.
        assert_eq!(ring.bounds.x, layout.avatar.x - AVATAR_RING);
        assert_eq!(ring.bounds.width, layout.avatar.width + AVATAR_RING * 2.0);
    }

    #[test]
    fn without_a_picture_the_circle_carries_the_initial() {
        let scene = draw(&model(false, true));
        let layout = Layout::for_surface(WIDTH, HEIGHT);

        assert_eq!(scene.images.len(), 1, "only the wallpaper");
        let disc = scene
            .overlays
            .iter()
            .find(|shape| shape.bounds == layout.avatar)
            .expect("a filled circle where the picture would be");
        assert_eq!(disc.radii.top_left, layout.avatar.width * 0.5);
        let initial = text(&scene, "C");
        assert_eq!(initial.baseline.0, layout.avatar.x);
        assert_eq!(initial.style.size, layout.avatar.width * INITIAL_RATIO);
    }

    #[test]
    fn an_empty_field_says_who_is_logged_in_behind_a_padlock() {
        let scene = draw(&model(true, true));
        let layout = Layout::for_surface(WIDTH, HEIGHT);

        // One run, not three: the renderer centers the mark and the words together because it
        // shaped them together, which is the only way a pure scene can center a group at all.
        let placeholder = text(
            &scene,
            &format!("{LOCK_GLYPH}{LOCK_GLYPH_GAP}Logged in as cachy"),
        );
        assert_eq!(placeholder.style.color, Theme::DEFAULT.palette.text_muted);
        let constraint = placeholder.constraint.expect("a budget");
        assert_eq!(constraint.alignment, TextAlignment::Center);
        assert_eq!(placeholder.baseline.0, layout.field.x + field::PADDING);
        assert_eq!(constraint.maximum_width, usable_width(layout.field));
        assert!(!texts(&scene).iter().any(|run| run.contains(MASK_DOT)));
    }

    #[test]
    fn the_greeting_wears_three_tones_over_the_one_run_it_is() {
        let scene = draw(&model(true, true));
        let content = format!("{LOCK_GLYPH}{LOCK_GLYPH_GAP}Logged in as cachy");
        let placeholder = text(&scene, &content);
        let palette = Theme::DEFAULT.palette;

        // The run's own colour is the label's, and the two stretches that differ say so as byte
        // ranges into exactly this content — the same bytes the shaper is about to lay out.
        assert_eq!(placeholder.style.color, palette.text_muted);
        assert_eq!(placeholder.tints.len(), 2);

        let mark = placeholder.tints[0];
        assert_eq!(&content[mark.start..mark.end], LOCK_GLYPH);
        assert_eq!(mark.color, palette.info);

        let name = placeholder.tints[1];
        assert_eq!(&content[name.start..name.end], "cachy");
        assert_eq!(name.color, palette.primary);
        // The accent is the tone the edge around this field and the ring around the portrait
        // above it already wear, so the name belongs to the same screen rather than to itself.
        assert_eq!(name.color, palette.primary);
    }

    #[test]
    fn a_name_too_long_for_the_field_keeps_its_tone_as_far_as_it_survives() {
        let mut model = Lockscreen::new("l".repeat(300), None, None).expect("a locked page");
        model.handle(Event::Locked);
        let layout = Layout::for_surface(WIDTH, HEIGHT);
        let scene = super::scene(&model, &layout, &Theme::DEFAULT);

        let placeholder = texts(&scene)
            .into_iter()
            .find(|run| run.contains("Logged in as"))
            .expect("the greeting");
        let run = scene
            .clipped_text
            .iter()
            .find(|run| run.content == placeholder)
            .expect("the run");

        // The budget is still the padded one, so the ellipsis lands inside the capsule rather
        // than under its curve, and the name's tint still covers the bytes it was given: what
        // the overflow removes is the shaper's business, and it removes it from the end.
        let constraint = run.constraint.expect("a budget");
        assert_eq!(constraint.maximum_width, usable_width(layout.field));
        assert_eq!(constraint.overflow, TextOverflow::EndEllipsis);
        let name = run.tints[1];
        assert_eq!(name.end, run.content.len());
        assert_eq!(name.color, Theme::DEFAULT.palette.primary);
    }

    #[test]
    fn the_field_wears_the_accent_at_the_medium_width() {
        let scene = draw(&model(true, true));
        let layout = Layout::for_surface(WIDTH, HEIGHT);

        let well = scene
            .overlays
            .iter()
            .find(|shape| shape.bounds == layout.field)
            .expect("the field");
        let border = well.border.expect("an edge against any wallpaper");
        assert_eq!(border.width, METRICS.border.medium);
        assert_eq!(border.width, 2.0);
        assert_eq!(border.color, Theme::DEFAULT.palette.primary);
        // The shape is untouched: still the capsule every field in this shell draws.
        assert_eq!(well.radii.top_left, field::RADIUS);
    }

    #[test]
    fn a_row_of_dots_stops_before_the_padding_rather_than_running_under_the_curve() {
        // Empty, exactly full, and one past full — the boundary the field is drawn against.
        let size = field::TEXT_SIZE;
        let dot = size * MASK_DOT_WIDTH_RATIO;
        let room_for_ten = dot * 10.0;

        assert_eq!(visible_dots(0, room_for_ten, size), 0);
        assert_eq!(visible_dots(9, room_for_ten, size), 9, "under the cap");
        assert_eq!(visible_dots(10, room_for_ten, size), 10, "exactly full");
        assert_eq!(visible_dots(11, room_for_ten, size), 10, "one too many");
        assert_eq!(
            visible_dots(1024, room_for_ten, size),
            10,
            "leaning on a key"
        );
        // A field too narrow to hold one whole dot draws none rather than half of one.
        assert_eq!(visible_dots(5, dot - 0.01, size), 0);
        assert_eq!(visible_dots(5, 0.0, size), 0);
    }

    #[test]
    fn a_password_longer_than_the_field_is_still_a_field_full_of_whole_dots() {
        let mut model = model(true, true);
        for _ in 0..600 {
            model.handle(Event::Text('x'));
        }
        let layout = Layout::for_surface(WIDTH, HEIGHT);
        let scene = draw(&model);

        let mask = scene
            .clipped_text
            .iter()
            .find(|run| run.content.starts_with(MASK_DOT))
            .expect("a mask");
        let drawn = mask.content.chars().count();
        assert!(drawn < 600, "the row stopped growing");
        assert_eq!(
            drawn,
            visible_dots(600, usable_width(layout.field), field::TEXT_SIZE)
        );
        // Whole dots only, and every one of them inside the padding.
        let widest = drawn as f32 * field::TEXT_SIZE * MASK_DOT_WIDTH_RATIO;
        assert!(widest <= usable_width(layout.field));
    }

    #[test]
    fn nothing_in_the_field_is_given_more_room_than_the_field_keeps() {
        // Including the one string a PAM module wrote, which is the longest this screen can draw.
        let layout = Layout::for_surface(WIDTH, HEIGHT);
        let budget = usable_width(layout.field);
        let mut model = model(true, true);

        let mut scenes = vec![draw(&model)];
        model.handle(Event::Text('x'));
        scenes.push(draw(&model));
        model.handle(Event::Submit);
        model.submitted(Generation::nth(1));
        scenes.push(draw(&model));

        for scene in &scenes {
            for run in &scene.clipped_text {
                let Some(constraint) = run.constraint else {
                    continue;
                };
                if run.baseline.1 == layout.field.text_baseline(field::TEXT_SIZE) {
                    assert!(
                        constraint.maximum_width <= budget,
                        "{:?} was given {} of {budget}",
                        run.content,
                        constraint.maximum_width
                    );
                    assert_eq!(constraint.overflow, TextOverflow::EndEllipsis);
                }
            }
        }
    }

    #[test]
    fn the_mask_draws_one_dot_per_typed_character() {
        let mut model = model(true, true);
        for character in "héllo".chars() {
            model.handle(Event::Text(character));
        }
        let scene = draw(&model);

        let mask = text(&scene, &MASK_DOT.repeat(5));
        assert_eq!(mask.constraint.unwrap().alignment, TextAlignment::Center);
        assert_eq!(mask.style.color, Theme::DEFAULT.palette.text);
        // The placeholder went with the first character.
        assert!(!texts(&scene).contains(&"Logged in as cachy"));
        assert!(!texts(&scene).contains(&LOCK_GLYPH));
    }

    #[test]
    fn the_field_says_it_is_checking_while_a_question_is_out() {
        let mut model = model(true, true);
        model.handle(Event::Text('x'));
        model.handle(Event::Submit);
        model.submitted(Generation::nth(1));
        let scene = draw(&model);

        assert!(texts(&scene).contains(&CHECKING));
        assert!(!texts(&scene).iter().any(|run| run.contains(MASK_DOT)));
    }

    #[test]
    fn a_refusal_is_said_under_the_field_in_danger() {
        let mut model = model(true, true);
        model.handle(Event::CapsLock(true));
        model.handle(Event::Text('x'));
        model.handle(Event::Submit);
        model.submitted(Generation::nth(1));
        model.handle(Event::Outcome(
            Generation::nth(1),
            Outcome::Rejected("Wrong password".into()),
        ));
        let scene = draw(&model);
        let layout = Layout::for_surface(WIDTH, HEIGHT);

        let message = text(&scene, "Wrong password");
        assert_eq!(message.style.color, Theme::DEFAULT.palette.danger);
        assert_eq!(message.baseline.1, layout.message.baseline);
        assert_eq!(message.constraint.unwrap().alignment, TextAlignment::Center);
        // Caps Lock is on too, but the refusal is the line: one message under the field.
        assert!(!texts(&scene).contains(&CAPS_LOCK_ON));
    }

    #[test]
    fn caps_lock_is_a_warning_only_while_nothing_has_gone_wrong() {
        let mut model = model(true, true);
        assert!(!texts(&draw(&model)).contains(&CAPS_LOCK_ON));

        model.handle(Event::CapsLock(true));
        let scene = draw(&model);
        assert_eq!(
            text(&scene, CAPS_LOCK_ON).style.color,
            Theme::DEFAULT.palette.warning
        );
    }

    #[test]
    fn the_readings_sit_in_their_corners_and_are_omitted_when_absent() {
        let mut model = model(true, true);
        assert_eq!(
            texts(&draw(&model)),
            vec![format!("{LOCK_GLYPH}{LOCK_GLYPH_GAP}Logged in as cachy").as_str()],
            "nothing read yet: no clock, no date, no layout"
        );

        model.handle(Event::Clock {
            clock: "10:44".into(),
            date: "sábado, 16 mayo 2026".into(),
        });
        model.handle(Event::Layout(Some("English (US)".into())));
        let scene = draw(&model);
        let layout = Layout::for_surface(WIDTH, HEIGHT);

        let clock = text(&scene, "10:44");
        assert_eq!(clock.style.size, layout.clock.size);
        assert_eq!(clock.constraint.unwrap().alignment, TextAlignment::End);
        assert_eq!(clock.baseline.1, layout.clock.baseline);
        let date = text(&scene, "sábado, 16 mayo 2026");
        assert_eq!(date.constraint.unwrap().alignment, TextAlignment::End);
        let label = text(&scene, "Layout: English (US)");
        assert_eq!(label.baseline.0, layout.layout_label.bounds.x);
        // The three corner readings share one tone. Nothing up here is subordinate to anything
        // else: the layout's name is as much a statement of fact as the hour is.
        assert_eq!(label.style.color, Theme::DEFAULT.palette.text);
        assert_eq!(clock.style.color, Theme::DEFAULT.palette.text);
        assert_eq!(date.style.color, Theme::DEFAULT.palette.text);
        // Every run on this screen is set in the shell's own face, the padlock's included: that
        // stack lists the symbol face second, so the one glyph no text face carries resolves
        // through the fallback that exists for it rather than through a run of its own.
        for run in &scene.clipped_text {
            assert_eq!(run.style.font_stack, FontStack::UI, "{}", run.content);
        }
    }

    #[test]
    fn everything_standing_on_the_wallpaper_is_drawn_after_it() {
        // The renderer draws shapes, then images, then overlays, then this text. A field or a
        // word put in the shapes or text layers would be under the wallpaper.
        let scene = draw(&model(true, true));

        assert_eq!(
            scene.shapes.len(),
            1,
            "the floor is the only shape under the images"
        );
        assert!(scene.text.is_empty());
        assert!(!scene.overlays.is_empty());
        assert!(!scene.clipped_text.is_empty());
        assert!(scene.editor_clip.is_none(), "no scissor narrows the words");
    }

    #[test]
    fn the_chosen_theme_reaches_the_drawn_colours() {
        let model = model(true, true);
        let layout = Layout::for_surface(WIDTH, HEIGHT);
        let dark = scene(&model, &layout, &Theme::DEFAULT);
        let light = scene(
            &model,
            &layout,
            &Theme {
                palette: crate::theme::ThemeId::CatppuccinLatte.palette(),
                ..Theme::DEFAULT
            },
        );

        assert_ne!(dark.shapes[0].fill, light.shapes[0].fill);
        assert_ne!(
            dark.clipped_text[0].style.color,
            light.clipped_text[0].style.color
        );
        assert_eq!(dark.shapes[0].bounds, light.shapes[0].bounds);
        assert_eq!(dark.overlays.len(), light.overlays.len());
    }
}
