//! A second profile-sized card, fixed above the scrollable controls.
use super::*;

#[derive(Clone, Copy, Debug)]
pub(super) struct Card {
    pub(super) controls: MediaControls,
    time_width: f32,
}

impl Layout {
    pub(crate) fn with_media(
        mut self,
        rows: &[Control],
        _height: i32,
        scroll: usize,
        state: Option<&NowPlaying>,
    ) -> Self {
        if self.tab != Tab::Home {
            return self;
        }
        let Some(state) = state else {
            return self;
        };
        let extra = HEADER_HEIGHT + ROW_GAP;
        // Preserve the profile, media card and at least one usable body row on tiny screens,
        // without ever changing the panel's fixed height.
        if self.panel.height < 2.0 * extra + 2.0 * PANEL_PADDING + ROW_HEIGHT {
            return self;
        }
        self.media = Some(Card {
            controls: state.controls,
            // Size both clocks by the total so seeking across an hour never
            // moves the rail out from under the pointer.
            time_width: if state.length >= 3600.0 { 60.0 } else { 40.0 },
        });
        self.scroll = self.clamp_scroll(rows, scroll);
        self
    }

    pub(crate) fn has_media(self) -> bool {
        self.media.is_some()
    }

    pub(super) fn media_card(self) -> Rect {
        let mut card = self.header_card();
        card.y += card.height + ROW_GAP;
        card
    }

    pub(super) fn media_button(self, button: MediaButton) -> Rect {
        let card = self.media_card();
        let right = card.x + card.width - PANEL_PADDING;
        match button {
            MediaButton::Player => Rect::new(right - 122.0, card.y + 5.0, 122.0, 22.0),
            MediaButton::Seek => {
                let width = self.media.map_or(0.0, |media| media.time_width);
                let start = card.x + 2.0 * PANEL_PADDING + AVATAR_SIZE + width + 4.0;
                let end = right - width - ROW_GAP;
                Rect::new(start, card.y + 57.0, end - start, 23.0)
            }
            _ => {
                let offset = match button {
                    MediaButton::Shuffle => 4.0,
                    MediaButton::Previous => 3.0,
                    MediaButton::PlayPause => 2.0,
                    MediaButton::Next => 1.0,
                    _ => 0.0,
                };
                Rect::new(right - 28.0 - offset * 30.0, card.y + 28.0, 28.0, 28.0)
            }
        }
    }

    pub(crate) fn media_fraction(self, x: f32) -> f64 {
        let track = self.media_button(MediaButton::Seek);
        f64::from(((x - track.x) / track.width).clamp(0.0, 1.0))
    }
}

fn duration(seconds: f64) -> String {
    let seconds = seconds as u64;
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

#[test]
fn media_time_shows_hours_without_wrapping_at_a_day() {
    for (seconds, expected) in [
        (0.0, "0:00"),
        (3599.99, "59:59"),
        (3600.0, "1:00:00"),
        (9285.0, "2:34:45"),
        (86400.0, "24:00:00"),
        (604800.0, "168:00:00"),
    ] {
        assert_eq!(duration(seconds), expected);
    }
}

pub(super) fn draw(
    scene: &mut OverlayScene,
    layout: Layout,
    view: MediaView<'_>,
    colors: Colors,
    hover: Option<ControlTarget>,
    focus: Option<ControlTarget>,
) {
    let state = view.state;
    let controls = state.controls;
    let card = layout.media_card();
    let hovered = |button| controls.allows(button) && hover == Some(ControlTarget::Media(button));
    let focused = |button| controls.allows(button) && focus == Some(ControlTarget::Media(button));
    scene.shapes.push(RoundedRect::new(
        card,
        CornerRadii::all(ROW_RADIUS),
        colors.row,
    ));
    let cover = Rect::new(
        card.x + PANEL_PADDING,
        card.y + PANEL_PADDING,
        AVATAR_SIZE,
        AVATAR_SIZE,
    );
    if let Some(pixels) = &state.art {
        scene.images.push(OverlayImage {
            source: format!("media:{}", state.generation).into(),
            pixels: Some(pixels.clone()),
            bounds: cover,
            corner_radius: 10.0,
            opacity: 1.0,
        });
    } else {
        scene.shapes.push(RoundedRect::new(
            cover,
            CornerRadii::all(10.0),
            colors.track,
        ));
        scene.icon_glyphs.push(OverlayIconGlyph {
            content: "\u{f075a}".into(),
            visual_bounds: cover,
            style: TextStyle::new(FontStack::SYMBOLS, 28.0, colors.accent),
        });
    }
    let left = cover.x + cover.width + PANEL_PADDING;
    let player = layout.media_button(MediaButton::Player);
    let actions = layout.media_button(MediaButton::Shuffle);
    let title = Rect::new(left, card.y, player.x - left - ROW_GAP, 28.0);
    let detail = Rect::new(left, card.y + 28.0, actions.x - left - ROW_GAP, 28.0);
    scene.text.push(text(
        &state.title,
        title,
        card.y + 22.0,
        14.0,
        colors.text,
        TextAlignment::Start,
    ));
    let byline = match (state.artist.is_empty(), state.album.is_empty()) {
        (false, false) => format!("{} · {}", state.artist, state.album),
        (false, true) => state.artist.clone(),
        (true, false) => state.album.clone(),
        _ => String::new(),
    };
    scene.text.push(text(
        &byline,
        detail,
        card.y + 46.0,
        USER_UPTIME_SIZE,
        colors.text_muted,
        TextAlignment::Start,
    ));
    let selectable = controls.allows(MediaButton::Player);
    let (player_fill, player_ink) = colors.control.paint(
        hovered(MediaButton::Player),
        Color::TRANSPARENT,
        if selectable {
            colors.accent
        } else {
            colors.text_muted
        },
    );
    if hovered(MediaButton::Player) || focused(MediaButton::Player) {
        scene.shapes.push(control::focused(
            RoundedRect::new(player, CornerRadii::all(11.0), player_fill),
            focused(MediaButton::Player),
            player_ink,
        ));
    }
    let mut label = player;
    if selectable {
        label.width -= 22.0;
        scene.icon_glyphs.push(OverlayIconGlyph {
            content: "\u{f0453}".into(),
            visual_bounds: Rect::new(label.x + label.width, player.y, 22.0, 22.0),
            style: TextStyle::new(FontStack::SYMBOLS, 14.0, player_ink),
        });
    }
    scene.text.push(text(
        &state.source,
        label,
        card.y + 20.0,
        11.0,
        player_ink,
        TextAlignment::End,
    ));

    for (button, glyph, active) in [
        (
            MediaButton::Shuffle,
            "\u{f049d}",
            controls.shuffle == Some(true),
        ),
        (MediaButton::Previous, "\u{f04ae}", false),
        (
            MediaButton::PlayPause,
            if controls.playing {
                "\u{f03e4}"
            } else {
                "\u{f040a}"
            },
            false,
        ),
        (MediaButton::Next, "\u{f04ad}", false),
        (
            MediaButton::Repeat,
            if controls.repeat == Some(Repeat::Track) {
                "\u{f0458}"
            } else {
                "\u{f0456}"
            },
            matches!(controls.repeat, Some(Repeat::Playlist | Repeat::Track)),
        ),
    ] {
        let bounds = layout.media_button(button);
        let primary = button == MediaButton::PlayPause && controls.allows(button);
        let rest_ink = if primary {
            colors.on_accent
        } else if !controls.allows(button) {
            colors.slider_track
        } else if active {
            colors.accent
        } else {
            colors.text
        };
        let (fill, color) = colors.control.paint(
            hovered(button),
            if primary {
                colors.accent
            } else {
                Color::TRANSPARENT
            },
            rest_ink,
        );
        if primary || hovered(button) || focused(button) {
            scene.shapes.push(control::focused(
                control::circle(bounds, fill),
                focused(button),
                color,
            ));
        }
        scene.icon_glyphs.push(OverlayIconGlyph {
            content: glyph.into(),
            visual_bounds: bounds,
            style: TextStyle::new(FontStack::SYMBOLS, if primary { 19.0 } else { 16.0 }, color),
        });
    }

    let (Some(media), Some(elapsed)) = (layout.media, view.elapsed.filter(|_| state.length > 0.0))
    else {
        return;
    };
    let track = layout.media_button(MediaButton::Seek);
    let rail = Rect::new(track.x, track.y + 9.0, track.width, 5.0);
    scene.shapes.push(RoundedRect::new(
        rail,
        CornerRadii::all(2.5),
        colors.slider_track,
    ));
    let width = rail.width * (elapsed / state.length).clamp(0.0, 1.0) as f32;
    if width > 0.0 {
        scene.shapes.push(RoundedRect::new(
            Rect::new(rail.x, rail.y, width, rail.height),
            CornerRadii::all(2.5_f32.min(width / 2.0)),
            colors.accent,
        ));
    }
    if hovered(MediaButton::Seek) || focused(MediaButton::Seek) {
        scene.shapes.push(control::circle(
            Rect::new(rail.x + width - 5.0, rail.y - 2.5, 10.0, 10.0),
            colors.accent,
        ));
    }
    for (seconds, x, align) in [
        (elapsed, left, TextAlignment::Start),
        (
            state.length,
            rail.x + rail.width + ROW_GAP,
            TextAlignment::End,
        ),
    ] {
        scene.text.push(text(
            &duration(seconds),
            Rect::new(x, track.y, media.time_width, track.height),
            card.y + 72.0,
            10.0,
            colors.text_muted,
            align,
        ));
    }
}
