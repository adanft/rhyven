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
use crate::shared::ui::field::{self, ICON_SLOT_WIDTH, PADDING};
use crate::shared::ui::{
    Border, Color, CornerRadii, FontStack, Rect, RoundedRect, TextAlignment, TextConstraint,
    TextOverflow, TextStyle,
};
use crate::theme::{Metrics, Palette, Theme};

const METRICS: Metrics = Theme::DEFAULT.metrics;

/// The ring around the portrait, in the accent. The same edge the control centre draws around
/// the same picture, at the width that fits a portrait this much larger.
const AVATAR_RING: f32 = 3.0;
/// The mark at the head of the empty field: the padlock the power menu draws on its lock tile.
const LOCK_GLYPH: &str = "\u{f456}";
/// One masked character.
const MASK_DOT: &str = "\u{25cf}";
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
    border: Color,
    text: Color,
    muted: Color,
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
            border: palette.border,
            text: palette.text,
            muted: palette.text_muted,
            danger: palette.danger,
            warning: palette.warning,
        }
    }
}

/// Draws the lock screen for one output.
#[allow(dead_code, reason = "consumed by the lock session, the next work unit")]
pub(crate) fn scene(model: &Lockscreen, layout: &Layout, theme: &Theme) -> OverlayScene {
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

    draw_readings(&mut scene, model, layout, colors);
    draw_portrait(&mut scene, model, layout, colors);
    draw_field(&mut scene, model, layout, colors);
    draw_message(&mut scene, model, layout, colors);
    scene
}

fn draw_readings(scene: &mut OverlayScene, model: &Lockscreen, layout: &Layout, colors: Colors) {
    if let Some(name) = model.layout() {
        scene.clipped_text.push(anchored(
            &format!("Layout: {name}"),
            layout.layout_label,
            colors.muted,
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

fn draw_field(scene: &mut OverlayScene, model: &Lockscreen, layout: &Layout, colors: Colors) {
    let bounds = layout.field;
    // The shell's field is a fill and nothing else, because it is a well sunk into a panel. This
    // one stands on a wallpaper with no panel under it, and a well needs an edge to be read as
    // one against a picture that could be any tone.
    let mut well = RoundedRect::new(bounds, CornerRadii::all(field::RADIUS), colors.surface);
    well.border = Some(Border {
        width: METRICS.border.thin,
        color: colors.border,
    });
    scene.overlays.push(well);

    let baseline = bounds.text_baseline(field::TEXT_SIZE);
    if let Phase::Checking(_) = model.phase() {
        scene.clipped_text.push(centered(
            CHECKING,
            bounds,
            baseline,
            field::TEXT_SIZE,
            colors.muted,
        ));
    } else if model.typed() > 0 {
        scene.clipped_text.push(centered(
            &MASK_DOT.repeat(model.typed()),
            bounds,
            baseline,
            field::TEXT_SIZE,
            colors.text,
        ));
    } else {
        scene.clipped_text.push(OverlayText::new(
            LOCK_GLYPH,
            (bounds.x + PADDING, bounds.glyph_baseline(field::ICON_SIZE)),
            TextStyle::new(FontStack::SYMBOLS, field::ICON_SIZE, colors.muted),
        ));
        let text_x = bounds.x + PADDING + ICON_SLOT_WIDTH;
        scene.clipped_text.push(OverlayText {
            content: format!("Logged in as {}", model.user()),
            baseline: (text_x, baseline),
            style: TextStyle::new(FontStack::UI, field::TEXT_SIZE, colors.muted),
            constraint: Some(TextConstraint {
                maximum_width: (bounds.x + bounds.width - PADDING - text_x).max(0.0),
                maximum_lines: 1,
                alignment: TextAlignment::Start,
                overflow: TextOverflow::EndEllipsis,
            }),
        });
    }
}

fn draw_message(scene: &mut OverlayScene, model: &Lockscreen, layout: &Layout, colors: Colors) {
    let (content, color) = match model.failure() {
        Some(failure) => (failure, colors.danger),
        None if model.caps_lock() => (CAPS_LOCK_ON, colors.warning),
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
    }
}

/// One line centred in a box, in the UI face, clipped past its edges.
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

        let padlock = text(&scene, LOCK_GLYPH);
        assert_eq!(padlock.style.font_stack, FontStack::SYMBOLS);
        assert_eq!(padlock.baseline.0, layout.field.x + PADDING);
        let placeholder = text(&scene, "Logged in as cachy");
        assert_eq!(placeholder.style.color, Theme::DEFAULT.palette.text_muted);
        assert!(placeholder.baseline.0 > padlock.baseline.0);
        assert!(!texts(&scene).iter().any(|run| run.contains(MASK_DOT)));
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
            vec![LOCK_GLYPH, "Logged in as cachy"],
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
        assert_eq!(label.style.color, Theme::DEFAULT.palette.text_muted);
        // Every word is set in the shell's own face; the padlock is the one symbol.
        for run in &scene.clipped_text {
            if run.content != LOCK_GLYPH {
                assert_eq!(run.style.font_stack, FontStack::UI, "{}", run.content);
            }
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
