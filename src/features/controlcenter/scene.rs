//! Pure geometry and drawing for the control center.

use super::model::{
    self, Control, ControlId, ControlKind, DeviceOption, HeaderAccessory, RowAction, Section, Tab,
    TabHeader,
};
use super::prompt::{self, PromptView};
use crate::features::media::{
    Button as MediaButton, Controls as MediaControls, NowPlaying, Repeat,
};
use crate::runtime::overlay::{
    BitmapIconRequest, BitmapIconSlot, OverlayIcon, OverlayIconGlyph, OverlayImage,
    OverlayRotatedIconGlyph, OverlayScene, OverlayText,
};
use crate::shared::i18n::{Language, tr, translate_control_text};
use crate::shared::ui::role;
use crate::shared::ui::{
    Border, Clip, Color, ControlColors, CornerRadii, FontStack, Pill, Rect, RoundedRect,
    RowGeometry, TextAlignment, TextConstraint, TextOverflow, TextStyle, ToggleSwitch, control,
    pill,
};
use crate::theme::{Palette, Theme};

mod media;
pub(crate) mod notifications;
pub(crate) use notifications::{NotificationTarget, NotificationsView};

/// Width of the left vertical tab navigation rail.
pub(crate) const SIDEBAR_WIDTH: f32 = 52.0;
const SIDEBAR_BUTTON: f32 = 36.0;
const SIDEBAR_GAP: f32 = 6.0;
const SIDEBAR_ICON_SIZE: f32 = 18.0;
const SIDEBAR_RADIUS: f32 = 10.0;
const SIDEBAR_BADGE_SIZE: f32 = 7.0;
const SIDEBAR_MIN_HEIGHT: f32 = PANEL_PADDING * 2.0 + SIDEBAR_BUTTON * 7.0 + SIDEBAR_GAP * 6.0;
const DETAIL_HEADER_HEIGHT: f32 = 46.0;
const DETAIL_HEADER_DIVIDER_GAP: f32 = 13.0;
const HEADER_READING_WIDTH: f32 = 84.0;
const TAB_TITLE_SIZE: f32 = 16.0;
const CONTENT_WIDTH: f32 = 420.0;

const fn is_detail_tab(tab: Tab) -> bool {
    matches!(
        tab,
        Tab::Ethernet | Tab::Wifi | Tab::Bluetooth | Tab::Microphone | Tab::Sound
    )
}

/// How wide the panel is drawn. Shared with the question this panel opens, which is asked at the
/// same measure so it does not read as a second program's window opening over the first.
pub(crate) const PANEL_WIDTH: f32 = SIDEBAR_WIDTH + CONTENT_WIDTH;
const PANEL_PADDING: f32 = 12.0;
const PANEL_RADIUS: f32 = 16.0;
/// How far under the bar the panel's top edge sits.
///
/// Under the bar, never centered: this panel belongs to the bar module that opened it, and a menu
/// that appears in the middle of the screen has walked away from the thing that was pressed.
///
/// The bar's own end comes from the bar, and the seam below it from [`seam`] — shared with the
/// notification center, which is opened from the same bar and has to land at the same height. It
/// used to be written here as forty-five, a bar of forty-two and three below it: a copy of a
/// number that lives in another process, which went wrong the first time a file could change the
/// bar's margins.
pub(crate) use crate::shared::ui::seam::UNDER_THE_BAR as PANEL_GAP;

/// Where the panel hangs when nothing told it where the bar ends.
///
/// Only reached by a `controlcenter` typed by hand, which has no bar behind it to ask. This
/// shell's own bar, as it comes.
pub(crate) const BAR_BOTTOM_FALLBACK: f32 = 42.0;
/// The closest the panel may sit to any screen edge, the reference's `space8`.
const EDGE_MARGIN: f32 = 8.0;
/// Fixed height of the unified control center panel across all tabs and states,
/// clamped only when the display itself is shorter than this plus edge margins.
pub(crate) const PANEL_HEIGHT: f32 = 520.0;
const _: () = assert!(PANEL_HEIGHT >= SIDEBAR_MIN_HEIGHT);
const ROW_HEIGHT: f32 = 54.0;
/// A heading is one muted line: barely taller than its own text.
const HEADING_HEIGHT: f32 = 18.0;

/// How tall a heading that carries a control stands.
///
/// The plain headings are the words and nothing else. This one has the rescan on it, and the
/// control is taller than the words — at the heading's own height it hung three pixels over the
/// row at each end, and the section's clip took them: the circle a pointer brought with it
/// arrived cut off at the top and the bottom.
const SCAN_HEIGHT: f32 = CONTROL_SIZE;
/// An info row is taller than a control row. It stacks a name over a reading where a control
/// keeps one line, and the reference gives it its own height rather than squeezing two lines
/// into the space made for one.
const INFO_HEIGHT: f32 = 64.0;
/// A card standing in for a list with nothing in it. Two lines and no control, so it needs less
/// room than an info row and more than one line of text.
const EMPTY_HEIGHT: f32 = 58.0;
const DETAIL_EMPTY_HEIGHT: f32 = 34.0;
const EMPTY_STATE_ICON_BOX: f32 = 36.0;
const EMPTY_STATE_ICON_SIZE: f32 = 28.0;
const EMPTY_STATE_TITLE_SIZE: f32 = 14.0;
const EMPTY_STATE_INSET: f32 = 24.0;
const ROW_GAP: f32 = 6.0;
const ROW_RADIUS: f32 = 12.0;
/// The card across the top: who is logged in, and how long the machine has been up.
///
/// A card rather than a title bar. "Controls" told nobody anything they did not already know from
/// having opened the panel, where a name and an uptime are two facts about the machine that are
/// otherwise nowhere on screen.
const HEADER_HEIGHT: f32 = 88.0;
const USER_NAME_SIZE: f32 = 16.0;
const USER_UPTIME_SIZE: f32 = 12.0;

/// The ring around the avatar, in the accent — a picture on a dark card needs an edge, and an
/// accent one says the card is about this user rather than merely showing them.
const AVATAR_RING: f32 = 2.0;
/// The user's picture, drawn round in the header.
const AVATAR_SIZE: f32 = 64.0;

/// The icon badge at a control's left edge. On a switch it IS the switch: it fills with the
/// accent when the thing is on, so the card needs no second control saying the same.
const GLYPH_BOX: f32 = 38.0;
/// The line under a card's title, saying what state it is in.
const SUBTITLE_SIZE: f32 = 12.0;
/// Between a name and the line under it — on the card at the top and on every card below it.
/// One distance, because it is one relationship: this is what that is.
const TITLE_GAP: f32 = Theme::DEFAULT.metrics.space.xxs;
const LABEL_SIZE: f32 = 13.0;
/// The mark inside a card's badge, a size up from the row text — the badge is 38px and a 13px
/// mark leaves it looking empty.
const BADGE_GLYPH_SIZE: f32 = 20.0;
/// A card's own name, a step above the rows' text and weighted to carry it.
const CARD_TITLE_SIZE: f32 = 14.0;
const VALUE_SIZE: f32 = 12.0;
/// The line under a device entry's name: what it is, how strong it is, whether it is secured. A
/// step under the name it sits beneath, so the two read as a fact and its footnote.
const META_SIZE: f32 = VALUE_SIZE - 1.0;

/// The rail every level in this panel runs on, and the knob that rides it.
///
/// One pair, read by the quick controls at the top and by the per-application levels below them.
/// They used to be two: a quick track stood 8 tall with a 14px knob and every other track was a
/// 5px hairline with no knob at all, which made the same control read as two different kinds of
/// thing depending on where in the panel it appeared. The quick controls' own numbers are the
/// ones that survived, so their geometry is exactly what it was.
const TRACK_HEIGHT: f32 = 8.0;
const HANDLE_SIZE: f32 = 14.0;
/// How tall a level is to a pointer.
///
/// Not the row. A track is eight pixels of the fifty-four a row stands, and a level that answered
/// all fifty-four took the pointer from the card it sits in: aiming anywhere on a volume card lit
/// its slider and gave the wheel to it, including the half of the card that is the name.
///
/// Not the eight either, because a target that thin is one nobody hits. The handle is fourteen and
/// this is that with air either side — the smallest a pointer lands on without being aimed, and
/// still less than half the row.
const TRACK_GRAB: f32 = 24.0;
/// A quick control is a mark and a level and nothing else — no name, because the mark is the
/// name, and no reading, because the fill is the reading.
const QUICK_ICON_WIDTH: f32 = 22.0;
/// The air between a card's own edge and anything drawn inside it — its leading mark, its words,
/// the control at its far end. One inset for every card, and a step on the shared scale rather
/// than a number chosen here.
const TRACK_INSET: f32 = Theme::DEFAULT.metrics.space.lg;
/// The air an adapter report keeps at both of its own ends — the mark at the leading edge, the
/// state word at the trailing one.
///
/// Its neighbours need no such thing: a card draws its contents inside a plate, and the plate's
/// edge is what holds them off the panel. A report has no plate, so its own inset is the only
/// thing between its mark and the panel's edge, and a wider step than [`TRACK_INSET`] is what it
/// takes for a plateless row to read as deliberately placed rather than as a card missing its
/// background.
const REPORT_INSET: f32 = Theme::DEFAULT.metrics.space.xxl;
/// The wider step the comment above claims, held where both are declared. It used to be a line in
/// a scene test comparing two constants, which the compiler folds away before the test can run.
const _: () = assert!(REPORT_INSET > TRACK_INSET);
const SWITCH_WIDTH: f32 = 44.0;
const SWITCH_HEIGHT: f32 = 24.0;
/// A fixed box at a row's right edge for a slider's percentage. Fixed rather than measured so the
/// track's length never changes as the number goes from `9%` to `100%` — a track that shortened
/// while you dragged it would move the value out from under the pointer.
const VALUE_WIDTH: f32 = 46.0;
/// Wide enough for the longest thing an info row says on its right — "Not connected".
const STATE_WIDTH: f32 = 92.0;
/// The control that opens a row's list, and the room it takes from that row's own control.
const CHEVRON_SIZE: f32 = 20.0;
const CHEVRON_GAP: f32 = 8.0;
/// The control that removes a device entry: the reference's word, never a bare ×.
///
/// The same pill its neighbour is, so the two stand at one height and each is as wide as its own
/// word. It used to be a 52px box 22 tall — shorter than the word beside it, and narrow enough that
/// "Forget" was drawn nearly edge to edge inside it.
const REMOVE_LABEL: &str = "Forget";
/// The lock a secured network wears on its meta line, and the room reserved for it.
const GLYPH_LOCK: &str = "\u{f033e}";
const LOCK_SLOT: f32 = 13.0;
/// One device entry in a list row. Shorter than a control row: it carries a name and nothing to
/// adjust, so the height a slider needs would only be empty space.
const DEVICE_HEIGHT: f32 = 48.0;
const DEVICE_GAP: f32 = 4.0;
const AUDIO_DEVICE_GAP: f32 = 6.0;
const AUDIO_DEVICE_GLYPH_SIZE: f32 = 16.0;
/// A trailing word on a device entry, and the pill it is drawn in.
///
/// The shell's own labelled pill, taken from [`pill`] rather than measured here: the question this
/// panel opens and a notification card's commands are the same kind of thing — a word on a capsule
/// that answers a press — and each is as wide as the word written on it. This row used to reserve
/// one 64px box for every word instead, which fits "Connect" and cuts "Disconnect" short.
const ACTION_PILL: Pill = Pill::new(pill::HEIGHT, pill::PADDING);
const ACTION_HEIGHT: f32 = ACTION_PILL.height;
/// A glyph control that answers a press, drawn as a circle behind its mark. The shell's one
/// measurement for that affordance, so the panel offers the same target a toast and a modal do.
const CONTROL_SIZE: f32 = control::SIZE;
/// Profile-header settings button: slightly larger than compact row controls and recessed in the
/// control center's own panel background tone inside the user card.
const SETTINGS_BUTTON_SIZE: f32 = 30.0;
const SETTINGS_GLYPH_SIZE: f32 = Theme::DEFAULT.metrics.typography.glyph.sm;
/// Nerd Font cog icon for the Settings button inside the profile header card.
pub(crate) const GLYPH_SETTINGS: &str = "\u{f0493}";

/// How large the control at an application level's trailing edge stands.
///
/// The picture at the other end of the same row, rather than the shell's standalone control size.
/// Those two are that row's two ends and a reader takes them in together — where a toast's dismiss
/// or a modal's stands alone on a surface with nothing beside it to be measured against, and
/// twenty-four is right there. At twenty-four here the one control on the row read thin against
/// the twenty-eight opposite it.
const MUTE_SIZE: f32 = APP_ICON;

/// The mark inside it, at the proportion the shell's control keeps.
///
/// Written as that proportion rather than as the number it comes to, so growing the circle cannot
/// leave the mark behind — which is the half of this that was actually making it look thin.
const MUTE_GLYPH_SIZE: f32 = MUTE_SIZE * control::GLYPH_SIZE / control::SIZE;

/// The program's picture at a per-application level's leading edge.
///
/// The glyph ladder's largest step rather than a number of its own: this is a mark that is the
/// main thing in its cell rather than a label on something else, which is exactly what that rung
/// is for. Narrower than a card's [`GLYPH_BOX`] because it carries no badge behind it — the
/// picture is the picture, and a plate around it would make every application look switched on.
const APP_ICON: f32 = Theme::DEFAULT.metrics.typography.glyph.lg;
/// Between the two lines a per-application level stacks: the name and what it is playing on the
/// first, the track on the second.
const APP_LINE_GAP: f32 = Theme::DEFAULT.metrics.space.sm;
/// How tall the name line is: as tall as the text on it, which is the name's own size.
const APP_NAME_LINE: f32 = CARD_TITLE_SIZE;
/// How tall the track's line is: as tall as the knob, which is the tallest thing on it. A shorter
/// line would let the knob out of its own row and into the name above.
const APP_TRACK_LINE: f32 = HANDLE_SIZE;
/// Between the two-line block and the mute control at the row's trailing edge, and between the
/// picture and the block. The reference spends its own `spaceMd` in both places for the same
/// reason: these are the seams of one row, not the air inside a card.
const APP_CONTROL_GAP: f32 = Theme::DEFAULT.metrics.space.md;
/// Between the program's name and what it is playing, which read as one line with a step in it.
const APP_LABEL_GAP: f32 = Theme::DEFAULT.metrics.space.xs;
/// Between those two and the reading at the far end of their line.
const APP_VALUE_GAP: f32 = Theme::DEFAULT.metrics.space.sm;
/// How much of the label line the program's name gets when something is playing under it.
///
/// The reference's own split, kept as a proportion rather than as its pixels: the name is the
/// fact and the track title is its footnote, so the name takes about two thirds and the footnote
/// what is left. An even split reads as two equally important things, which they are not.
const APP_NAME_SHARE: f32 = 0.68;
/// The narrowest either label may be squeezed to before the other has to give way.
///
/// Three ems of the name's own size: about four characters and the ellipsis that replaces the
/// rest, which is the point below which a label has stopped being a label. Nothing on the shared
/// ladder measures a run of text, so this is stated in terms of the text it has to hold.
const APP_LABEL_FLOOR: f32 = CARD_TITLE_SIZE * 3.0;

/// Every colour the panel draws.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Colors {
    panel: Color,
    /// The hairline around the panel itself.
    panel_border: Color,
    row: Color,
    text: Color,
    text_muted: Color,
    accent: Color,
    /// Every tone a glyph control that answers a press is drawn in. The shell's own definition,
    /// which a notification card and the wireless question resolve from too: a role borrowed for
    /// its shade — `track` happens to hold the same one today — is a role that drifts the moment
    /// either surface is retuned.
    control: ControlColors,
    track: Color,
    /// The rail a slider or a switch runs on. The reference draws these on its outline tone —
    /// darker than the wells the prompts and pills sit in — so the fill's travel reads against
    /// a rail rather than against a panel.
    slider_track: Color,
    on_accent: Color,
}

impl Colors {
    pub(crate) const fn resolve(palette: &Palette) -> Self {
        Self {
            panel: role::panel_plate(palette),
            panel_border: palette.border,
            row: palette.surface,
            text: palette.text,
            text_muted: palette.text_muted,
            // The reference's accent for lit badges, lit subtitles and slider fills is its
            // `primary`, not its tertiary.
            accent: palette.primary,
            // Every surface that answers a press has to answer it the same way, and they can only
            // do that if one definition decides it for all of them.
            control: ControlColors::resolve(palette),
            track: palette.surface_raised,
            slider_track: palette.border,
            on_accent: role::on_accent_fill(palette),
        }
    }
}

/// Which part of a row the pointer is addressing.
///
/// The glyph and the track are separate targets on purpose: pressing the speaker mutes, and
/// pressing the bar sets a level. Collapsing them would make muting impossible without also
/// moving the volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ControlTarget {
    /// One tab icon in the left vertical navigation rail.
    Sidebar(Tab),
    /// Primary right-aligned toggle switch inside a detail tab's pinned header.
    TabToggle,
    Media(MediaButton),
    /// The gear button in the top-right corner of the user profile card.
    Settings,
    /// One interactive control inside the integrated Notifications tab.
    Notification(NotificationTarget),
    Glyph(usize),
    /// The control that opens or closes a row's list.
    Chevron(usize),
    /// A pointer-only device entry surface; presses and keyboard navigation ignore it.
    Entry {
        row: usize,
        option: usize,
    },
    /// The control that removes one entry of a list.
    Remove {
        row: usize,
        option: usize,
    },
    Track(usize),
    /// The control that silences one application, at the trailing edge of its own row.
    ///
    /// Its own variant rather than [`Self::Glyph`], which used to carry it: on a per-application
    /// level the leading slot is now the program's picture and answers nothing, and the mute has
    /// moved across the row. [`Self::Chevron`] is already taken by the control that folds a
    /// section, so a trailing control needed a name of its own rather than a second meaning for
    /// one of those two.
    Mute(usize),
    Option {
        row: usize,
        option: usize,
    },
}

/// The panel's geometry for one surface size and row count.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Layout {
    pub panel: Rect,
    media: Option<media::Card>,
    rows: usize,
    /// How many whole lines have been scrolled past.
    ///
    /// Lines rather than pixels, and the reason is not taste: overlay text carries no clip, so a
    /// row half off the top would draw its name straight through the card above it. Scrolling by
    /// whole lines means every row is either wholly on screen or not drawn at all, and the panel
    /// needs no clipping to be correct.
    scroll: usize,
    pub(crate) tab: Tab,
    open: Option<Section>,
    header_toggle_enabled: bool,
    language: Language,
}

impl Layout {
    /// The panel with nothing expanded, which is what most of this file's tests want.
    ///
    /// `#[cfg(test)]` rather than an allow for being unused: every one of its ninety-two callers
    /// is a test, and saying so is the difference between a wrapper that exists for the suite and
    /// one that production forgot to call. The build proves it — gated out, the binary still
    /// links.
    #[cfg(test)]
    pub(crate) fn anchored(
        width: i32,
        height: i32,
        anchor_x: f32,
        controls: &[Control],
        scroll: usize,
    ) -> Self {
        Self::anchored_open(
            width,
            height,
            anchor_x,
            BAR_BOTTOM_FALLBACK,
            controls,
            scroll,
            None,
        )
    }

    #[cfg(test)]
    pub(crate) fn anchored_open(
        width: i32,
        height: i32,
        anchor_x: f32,
        bar_bottom: f32,
        controls: &[Control],
        scroll: usize,
        open: Option<Section>,
    ) -> Self {
        Self::anchored_with(
            width,
            height,
            anchor_x,
            bar_bottom,
            Tab::Home,
            open,
            controls,
            scroll,
        )
    }

    /// Hangs the unified panel under the bar, horizontally centered on the module that opened it
    /// and clamped to the screen.
    pub(crate) fn anchored_tab(
        width: i32,
        height: i32,
        anchor_x: f32,
        bar_bottom: f32,
        tab: Tab,
        controls: &[Control],
        scroll: usize,
    ) -> Self {
        Self::anchored_with(
            width,
            height,
            anchor_x,
            bar_bottom,
            tab,
            tab.section(),
            controls,
            scroll,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn anchored_with(
        width: i32,
        height: i32,
        anchor_x: f32,
        bar_bottom: f32,
        tab: Tab,
        open: Option<Section>,
        controls: &[Control],
        scroll: usize,
    ) -> Self {
        let rows = controls.len();
        let panel_height = (height as f32 - EDGE_MARGIN * 2.0).clamp(0.0, PANEL_HEIGHT);
        // The reference's clamps exactly: x follows the anchor's center until an edge pushes
        // back, and y is the fixed under-bar offset unless the screen is shorter than the panel.
        let x = (anchor_x - PANEL_WIDTH * 0.5)
            .min(width as f32 - PANEL_WIDTH - EDGE_MARGIN)
            .max(EDGE_MARGIN);
        let y = (bar_bottom + PANEL_GAP)
            .min(height as f32 - panel_height - EDGE_MARGIN)
            .max(EDGE_MARGIN);
        let panel = Rect::new(x, y, PANEL_WIDTH, panel_height);
        let unscrolled = Self {
            media: None,
            panel,
            rows,
            scroll: 0,
            tab,
            open,
            header_toggle_enabled: false,
            language: Language::En,
        };
        let max_scroll = unscrolled.detail_max_scroll(controls, open);
        Self {
            media: None,
            panel,
            rows,
            scroll: scroll.min(max_scroll),
            tab,
            open,
            header_toggle_enabled: false,
            language: Language::En,
        }
    }

    pub(crate) fn sidebar_pane(self) -> Rect {
        Rect::new(self.panel.x, self.panel.y, SIDEBAR_WIDTH, self.panel.height)
    }

    pub(crate) fn content_pane(self) -> Rect {
        Rect::new(
            self.panel.x + SIDEBAR_WIDTH,
            self.panel.y,
            (self.panel.width - SIDEBAR_WIDTH).max(0.0),
            self.panel.height,
        )
    }

    pub(crate) fn sidebar_button(self, tab: Tab) -> Rect {
        let index = Tab::ALL
            .iter()
            .position(|&candidate| candidate == tab)
            .unwrap_or(0);
        Rect::new(
            self.panel.x + (SIDEBAR_WIDTH - SIDEBAR_BUTTON) * 0.5,
            self.panel.y + PANEL_PADDING + index as f32 * (SIDEBAR_BUTTON + SIDEBAR_GAP),
            SIDEBAR_BUTTON,
            SIDEBAR_BUTTON,
        )
    }

    pub(crate) fn tab_header(self) -> Rect {
        let content = self.content_pane();
        Rect::new(
            content.x + PANEL_PADDING,
            self.panel.y + PANEL_PADDING,
            (content.width - PANEL_PADDING * 2.0).max(0.0),
            DETAIL_HEADER_HEIGHT,
        )
    }

    /// Right-aligned primary toggle switch inside a detail tab's pinned header.
    pub(crate) fn header_toggle(self) -> Rect {
        let header = self.tab_header();
        Rect::new(
            header.x + header.width - SWITCH_WIDTH,
            header.y + (header.height - SWITCH_HEIGHT) * 0.5,
            SWITCH_WIDTH,
            SWITCH_HEIGHT,
        )
    }

    pub(crate) const fn with_header_toggle(mut self, enabled: bool) -> Self {
        self.header_toggle_enabled = enabled;
        self
    }

    pub(crate) const fn with_language(mut self, language: Language) -> Self {
        self.language = language;
        self
    }

    /// How tall a row is, which a device list grows with its entries.
    fn row_height(self, controls: &[Control], index: usize) -> f32 {
        let is_audio = controls.get(index).is_some_and(|control| {
            matches!(control.id, ControlId::OutputDevice | ControlId::InputDevice)
        });
        match controls.get(index).map(|control| &control.kind) {
            Some(ControlKind::Devices { options }) => {
                let count = options.len() as f32;
                if count == 0.0 {
                    0.0
                } else {
                    DEVICE_HEIGHT * count
                        + if is_audio {
                            AUDIO_DEVICE_GAP * (count - 1.0)
                        } else {
                            ROW_GAP * (count - 1.0)
                        }
                        + if is_audio { 0.0 } else { DEVICE_GAP * 2.0 }
                }
            }
            // A compact report is a card among cards and takes the card height — the reference
            // sizes every card the same 54. The taller info height belongs to the detail
            // reports, which stack a name over an address, and a report with nothing to stack
            // keeps it too: the row's own height is untouched so nothing above or below it
            // moves, and the lone name centers in it rather than holding the upper line's place.
            Some(ControlKind::Info { .. }) if controls[index].is_compact() => ROW_HEIGHT,
            Some(ControlKind::Info { .. }) => INFO_HEIGHT,
            Some(ControlKind::Scan { .. }) => SCAN_HEIGHT,
            Some(ControlKind::Heading) => HEADING_HEIGHT,
            Some(ControlKind::Empty { .. }) if is_detail_tab(self.tab) => DETAIL_EMPTY_HEIGHT,
            Some(ControlKind::Empty { .. }) => EMPTY_HEIGHT,
            _ => ROW_HEIGHT,
        }
    }

    /// The band a row's own marks sit in: its glyph, its name, its reading.
    ///
    /// The whole row for anything that draws one band — an info row is taller than a control and
    /// centers in all of it — and only the top of a row that grows with what it lists, where a
    /// badge centered in the whole thing would sit halfway down a device list with nothing beside
    /// it.
    fn band(self, controls: &[Control], index: usize) -> f32 {
        match controls.get(index).map(|control| &control.kind) {
            Some(ControlKind::Devices { .. }) => ROW_HEIGHT,
            _ => self.row_height(controls, index),
        }
    }

    /// The control that removes a device entry, when it offers one.
    pub(crate) fn remove(self, controls: &[Control], index: usize, option: usize) -> Option<Rect> {
        let ControlKind::Devices { options } = &controls.get(index)?.kind else {
            return None;
        };
        if !options.get(option)?.removable {
            return None;
        }
        let entry = self.device(controls, index, option);
        let width = ACTION_PILL.budgeted(tr(self.language, REMOVE_LABEL));
        Some(Rect::new(
            entry.x + entry.width - TRACK_INSET - width,
            entry.y + (entry.height - ACTION_HEIGHT) * 0.5,
            width,
            ACTION_HEIGHT,
        ))
    }

    /// One device entry inside a list row.
    pub(crate) fn device(self, controls: &[Control], index: usize, option: usize) -> Rect {
        let row = self.row_for(controls, index);
        let is_audio = controls.get(index).is_some_and(|control| {
            matches!(control.id, ControlId::OutputDevice | ControlId::InputDevice)
        });
        Rect::new(
            row.x + if is_audio { 0.0 } else { DEVICE_GAP },
            row.y
                + if is_audio { 0.0 } else { DEVICE_GAP }
                + option as f32
                    * (DEVICE_HEIGHT
                        + if controls.get(index).is_some_and(|control| {
                            matches!(control.id, ControlId::OutputDevice | ControlId::InputDevice)
                        }) {
                            AUDIO_DEVICE_GAP
                        } else {
                            ROW_GAP
                        }),
            row.width - if is_audio { 0.0 } else { DEVICE_GAP * 2.0 },
            DEVICE_HEIGHT,
        )
    }

    /// The trailing word's bounds, shifted left when a separate Forget button follows it.
    ///
    /// As wide as the word it holds and no wider. One box for every word fits the shortest of them
    /// and cuts the rest short: "Disconnect" is half again as long as "Connect", and there is no
    /// width that suits both.
    fn device_word(self, controls: &[Control], index: usize, option: usize) -> Option<Rect> {
        let ControlKind::Devices { options } = &controls.get(index)?.kind else {
            return None;
        };
        let device = options.get(option)?;
        let entry = self.device(controls, index, option);
        let right = self
            .remove(controls, index, option)
            .map_or(entry.x + entry.width - TRACK_INSET, |remove| {
                remove.x - pill::GAP
            });
        let width = ACTION_PILL.budgeted(tr(self.language, action_word(device)));
        Some(Rect::new(
            right - width,
            entry.y + (entry.height - ACTION_HEIGHT) * 0.5,
            width,
            ACTION_HEIGHT,
        ))
    }

    /// The interactive primary action inside a device entry.
    ///
    /// `Active` is a state label in the reference, not a disabled whole-row button. Every other
    /// trailing word is the exact pill that receives hover and presses.
    pub(crate) fn device_action(
        self,
        controls: &[Control],
        index: usize,
        option: usize,
    ) -> Option<Rect> {
        let ControlKind::Devices { options } = &controls.get(index)?.kind else {
            return None;
        };
        let device = options.get(option)?;
        if matches!(device.action, RowAction::Busy)
            || matches!((device.action, device.is_default), (RowAction::Pick, true))
        {
            return None;
        }
        self.device_word(controls, index, option)
    }

    /// The user profile card across the top of the Home tab.
    pub(crate) fn header_card(self) -> Rect {
        let content = self.content_pane();
        Rect::new(
            content.x + PANEL_PADDING,
            self.panel.y + PANEL_PADDING,
            (content.width - PANEL_PADDING * 2.0).max(0.0),
            HEADER_HEIGHT,
        )
    }

    /// The settings button inside the profile card's top-right corner.
    pub(crate) fn settings_button(self) -> Rect {
        let card = self.header_card();
        Rect::new(
            card.x + card.width - PANEL_PADDING - SETTINGS_BUTTON_SIZE,
            card.y + PANEL_PADDING,
            SETTINGS_BUTTON_SIZE,
            SETTINGS_BUTTON_SIZE,
        )
    }

    /// How much of the content pane stands above the body.
    fn above_body(self) -> f32 {
        if self.tab == Tab::Home {
            (HEADER_HEIGHT + ROW_GAP) * if self.media.is_some() { 2.0 } else { 1.0 }
        } else {
            DETAIL_HEADER_HEIGHT + DETAIL_HEADER_DIVIDER_GAP
        }
    }

    /// A row's bounds, accounting for every row above it that may be taller than the default.
    /// Where one control sits, given that compact ones share their line with a neighbour.
    ///
    /// Walks the same pairing the model produces rather than a second guess at it: a hit test
    /// that paired differently from the drawing would resolve a press to the row beside the one
    /// under the pointer, and only on the lines where the two disagreed.
    pub(crate) fn row_for(self, controls: &[Control], index: usize) -> Rect {
        let content = self.content_pane();
        let content_width = (content.width - PANEL_PADDING * 2.0).max(0.0);
        let line = Self::line_of(controls, index).unwrap_or(0);
        let lines = self.line_heights(controls);
        let base_y = self.panel.y
            + PANEL_PADDING
            + self.above_body()
            + lines
                .iter()
                .take(line)
                .map(|height| *height + ROW_GAP)
                .sum::<f32>();
        let y = base_y - self.scroll_offset_with(controls, index, &lines);
        let (column, of) = model::lines(controls)
            .find_map(|(at, column, of)| (at == index).then_some((column, of)))
            .unwrap_or((0, 1));
        let width = if of > 1 && self.tab == Tab::Home {
            (content_width - ROW_GAP) * 0.5
        } else {
            content_width
        };
        Rect::new(
            content.x + PANEL_PADDING + column as f32 * (width + ROW_GAP),
            y,
            width,
            self.row_height(controls, index),
        )
    }

    /// Each line's height, in order.
    fn line_heights(self, controls: &[Control]) -> Vec<f32> {
        let mut heights = Vec::with_capacity(controls.len());
        let mut line_height = 0.0_f32;
        for (at, column, _) in model::lines(controls) {
            if column == 0 && line_height > 0.0 {
                heights.push(line_height);
                line_height = 0.0;
            }
            if let ControlKind::Devices { options } = &controls[at].kind {
                if !options.is_empty() {
                    if line_height > 0.0 {
                        heights.push(line_height);
                        line_height = 0.0;
                    }
                    heights.extend(options.iter().map(|_| DEVICE_HEIGHT));
                    // A non-audio list draws a frame above and below its entries that the
                    // per-entry lines do not carry. It rides on the last line so the panel is
                    // measured as tall as the list is actually drawn — without it, every such
                    // list left its final entry outgrowing the measured height by the frame.
                    let is_audio = matches!(
                        controls[at].id,
                        ControlId::OutputDevice | ControlId::InputDevice
                    );
                    if !is_audio && let Some(last) = heights.last_mut() {
                        *last += DEVICE_GAP * 2.0;
                    }
                    continue;
                }
                continue;
            }
            line_height = line_height.max(self.row_height(controls, at));
        }
        if line_height > 0.0 {
            heights.push(line_height);
        }
        heights
    }

    fn detail_first_row(self, controls: &[Control]) -> Option<usize> {
        if is_detail_tab(self.tab) {
            return (!controls.is_empty()).then_some(0);
        }
        let open = self.open?;
        controls
            .iter()
            .position(|control| model::is_section_detail(control.id, open))
    }

    fn row_in_detail_viewport(self, control: &Control) -> bool {
        is_detail_tab(self.tab)
            || self
                .open
                .is_some_and(|open| model::is_section_detail(control.id, open))
    }

    /// How far down the content the visible part starts, reusing precomputed `lines`.
    fn scroll_offset_with(self, controls: &[Control], index: usize, lines: &[f32]) -> f32 {
        if self.scroll == 0 {
            return 0.0;
        }
        if !is_detail_tab(self.tab) && self.open.is_none() {
            let room = self.panel.height - self.above_body() - PANEL_PADDING * 2.0;
            return RowGeometry::new(lines, room, ROW_GAP).offset(self.scroll);
        }
        if !self.row_in_detail_viewport(&controls[index]) {
            return 0.0;
        }
        let Some(detail) = self.detail_first_row(controls) else {
            return 0.0;
        };
        let first_line = Self::line_of(controls, detail).unwrap_or(0);
        let extents = &lines[first_line.min(lines.len())..];
        let viewport_height = self
            .detail_viewport_with(controls, Some(lines))
            .map_or(0.0, |rect| rect.height);
        RowGeometry::new(extents, viewport_height, ROW_GAP).offset(self.scroll)
    }

    fn detail_viewport_with(self, controls: &[Control], lines: Option<&[f32]>) -> Option<Rect> {
        let first = self.detail_first_row(controls)?;
        let first_line = Self::line_of(controls, first).unwrap_or(0);
        let prefix = if first_line == 0 {
            0.0
        } else if let Some(lines) = lines {
            lines
                .iter()
                .take(first_line)
                .map(|height| *height + ROW_GAP)
                .sum::<f32>()
        } else {
            self.line_heights(controls)
                .into_iter()
                .take(first_line)
                .map(|height| height + ROW_GAP)
                .sum::<f32>()
        };
        let top = self.panel.y + PANEL_PADDING + self.above_body() + prefix;
        let content = self.content_pane();
        Some(Rect::new(
            content.x + PANEL_PADDING,
            top,
            (content.width - PANEL_PADDING * 2.0).max(0.0),
            (self.panel.y + self.panel.height - PANEL_PADDING - top).max(0.0),
        ))
    }

    pub(crate) fn detail_viewport(self, controls: &[Control]) -> Option<Rect> {
        self.detail_viewport_with(controls, None)
    }

    /// The part of the panel that moves: the open section's own viewport when a section is open,
    /// and the body under the header card otherwise.
    ///
    /// A list whose section is folded away has no detail viewport of its own, so it takes the
    /// panel's own body instead: either way there is one edge past which a card is not there at
    /// all, as opposed to being there and cut.
    ///
    /// It is also the only region a wheel is answered over, and the two are the same rect for the
    /// same reason — it is the part of the panel that has somewhere to go — so they are read from
    /// one place rather than measured twice and left to drift apart.
    pub(crate) fn scroll_viewport(self, controls: &[Control]) -> Rect {
        self.detail_viewport(controls).unwrap_or_else(|| {
            let content = self.content_pane();
            let top = self.panel.y + PANEL_PADDING + self.above_body();
            let bottom = self.panel.y + self.panel.height - PANEL_PADDING;
            Rect::new(
                content.x + PANEL_PADDING,
                top,
                (content.width - PANEL_PADDING * 2.0).max(0.0),
                (bottom - top).max(0.0),
            )
        })
    }

    /// How many lines fit under the card, given the panel's fixed height.
    ///
    /// At least one, always. A viewport that fitted nothing would scroll forever without ever
    /// showing what it was scrolling to.
    #[cfg(test)]
    pub(crate) fn visible_lines(controls: &[Control]) -> usize {
        let probe = Self {
            media: None,
            panel: Rect::new(0.0, 0.0, PANEL_WIDTH, PANEL_HEIGHT),
            rows: controls.len(),
            scroll: 0,
            tab: Tab::Home,
            open: None,
            header_toggle_enabled: false,
            language: Language::En,
        };
        let room = PANEL_HEIGHT - probe.above_body() - PANEL_PADDING * 2.0;
        let lines = probe.line_heights(controls);
        let window = RowGeometry::new(&lines, room, ROW_GAP).window(0);
        window
            .fully_visible
            .len()
            .max(usize::from(!controls.is_empty()))
    }

    fn detail_max_scroll(self, controls: &[Control], open: Option<Section>) -> usize {
        if !is_detail_tab(self.tab) && open.is_none() {
            let lines = self.line_heights(controls);
            let room = self.panel.height - self.above_body() - PANEL_PADDING * 2.0;
            return RowGeometry::new(&lines, room, ROW_GAP).last_page_first();
        }
        let Some(first) = self.detail_first_row(controls) else {
            return 0;
        };
        let first_line = Self::line_of(controls, first).unwrap_or(0);
        let lines: Vec<f32> = self
            .line_heights(controls)
            .into_iter()
            .skip(first_line)
            .collect();
        RowGeometry::new(
            &lines,
            self.detail_viewport(controls)
                .map_or(0.0, |rect| rect.height),
            ROW_GAP,
        )
        .last_page_first()
    }

    pub(crate) fn max_scroll_for(self, controls: &[Control]) -> usize {
        if !is_detail_tab(self.tab) && self.open.is_none() {
            let lines = self.line_heights(controls);
            let room = self.panel.height - self.above_body() - PANEL_PADDING * 2.0;
            return RowGeometry::new(&lines, room, ROW_GAP).last_page_first();
        }
        self.detail_max_scroll(controls, self.open)
    }

    #[cfg(test)]
    pub(crate) fn max_scroll(controls: &[Control]) -> usize {
        let probe = Self {
            media: None,
            panel: Rect::new(0.0, 0.0, PANEL_WIDTH, PANEL_HEIGHT),
            rows: controls.len(),
            scroll: 0,
            tab: Tab::Home,
            open: None,
            header_toggle_enabled: false,
            language: Language::En,
        };
        let lines = probe.line_heights(controls);
        let room = PANEL_HEIGHT - probe.above_body() - PANEL_PADDING * 2.0;
        RowGeometry::new(&lines, room, ROW_GAP).last_page_first()
    }

    pub(crate) fn clamp_scroll(self, controls: &[Control], scroll: usize) -> usize {
        let mut layout = self;
        layout.scroll = 0;
        scroll.min(layout.max_scroll_for(controls))
    }

    pub(crate) fn scroll_by(self, controls: &[Control], delta: i32) -> usize {
        if !is_detail_tab(self.tab) && self.open.is_none() {
            let lines = self.line_heights(controls);
            let room = self.panel.height - self.above_body() - PANEL_PADDING * 2.0;
            return RowGeometry::new(&lines, room, ROW_GAP).scroll_by(self.scroll, delta);
        }
        let Some(first) = self.detail_first_row(controls) else {
            return 0;
        };
        let first_line = Self::line_of(controls, first).unwrap_or(0);
        let lines = self.line_heights(controls);
        RowGeometry::new(
            &lines[first_line.min(lines.len())..],
            self.detail_viewport(controls)
                .map_or(0.0, |rect| rect.height),
            ROW_GAP,
        )
        .scroll_by(self.scroll, delta)
    }

    pub(crate) fn reveal_target(self, controls: &[Control], target: ControlTarget) -> usize {
        if matches!(
            target,
            ControlTarget::Sidebar(_)
                | ControlTarget::TabToggle
                | ControlTarget::Settings
                | ControlTarget::Media(_)
                | ControlTarget::Notification(_)
        ) {
            return self.scroll;
        }
        let target_line = Self::target_line(controls, target);
        let lines = self.line_heights(controls);
        if !is_detail_tab(self.tab) && self.open.is_none() {
            let room = self.panel.height - self.above_body() - PANEL_PADDING * 2.0;
            return RowGeometry::new(&lines, room, ROW_GAP).reveal(self.scroll, target_line);
        }
        let Some(first) = self.detail_first_row(controls) else {
            return 0;
        };
        let first_line = Self::line_of(controls, first).unwrap_or(0);
        if target_line < first_line {
            return self.scroll;
        }
        RowGeometry::new(
            &lines[first_line.min(lines.len())..],
            self.detail_viewport(controls)
                .map_or(0.0, |rect| rect.height),
            ROW_GAP,
        )
        .reveal(self.scroll, target_line - first_line)
    }

    /// Whether a control is on screen at all. Anything else is neither drawn nor pressable — a
    /// row that answered a press from off the panel would act on something nobody could see.
    fn is_visible(self, controls: &[Control], index: usize) -> bool {
        let Some(line) = Self::line_of(controls, index) else {
            return false;
        };
        if !is_detail_tab(self.tab) && self.open.is_none() {
            let count = match &controls[index].kind {
                ControlKind::Devices { options } => options.len(),
                _ => 1,
            };
            let lines = self.line_heights(controls);
            let room = self.panel.height - self.above_body() - PANEL_PADDING * 2.0;
            let window = RowGeometry::new(&lines, room, ROW_GAP).window(self.scroll);
            let range = if window.fully_visible.is_empty() {
                window.visible
            } else {
                window.fully_visible
            };
            return line < range.end && line.saturating_add(count) > range.start;
        }
        let row = self.row_for(controls, index);
        if self.row_in_detail_viewport(&controls[index]) {
            return self.detail_viewport(controls).is_some_and(|viewport| {
                if let ControlKind::Devices { options } = &controls[index].kind {
                    options.iter().enumerate().any(|(option, _)| {
                        let entry = self.device(controls, index, option);
                        entry.y < viewport.y + viewport.height
                            && entry.y + entry.height > viewport.y
                    })
                } else {
                    row.y < viewport.y + viewport.height && row.y + row.height > viewport.y
                }
            });
        }
        row.y < self.panel.y + self.panel.height - PANEL_PADDING
            && row.y + row.height > self.panel.y + PANEL_PADDING
    }

    /// The glyph box at a row's left edge.
    /// A glyph box that accounts for taller rows above it.
    pub(crate) fn glyph_for(self, controls: &[Control], index: usize) -> Rect {
        let row = self.row_for(controls, index);
        if is_detail_slider(self.tab, controls.get(index)) {
            return Rect::new(
                row.x + TRACK_INSET,
                row.y + (row.height - MUTE_SIZE) * 0.5,
                MUTE_SIZE,
                MUTE_SIZE,
            );
        }
        if is_detail_switch(self.tab, controls.get(index)) {
            return Rect::new(
                row.x + TRACK_INSET,
                row.y + (self.band(controls, index) - GLYPH_BOX) * 0.5,
                QUICK_ICON_WIDTH,
                GLYPH_BOX,
            );
        }
        if is_quick(controls.get(index)) {
            // No badge behind it, so the mark is only as wide as the mark — and with no plate
            // under the row either, [`REPORT_INSET`] is the only thing holding the mark off the
            // panel, exactly as it is for the plateless report below. A plated row can afford the
            // narrower [`TRACK_INSET`] because its own plate already stands the contents off the
            // panel's edge; these two have no plate to do it for them.
            return Rect::new(
                row.x + REPORT_INSET,
                row.y + (row.height - QUICK_ICON_WIDTH) * 0.5,
                QUICK_ICON_WIDTH,
                QUICK_ICON_WIDTH,
            );
        }
        if app_stream(controls.get(index)).is_some() {
            // The program's own picture, and the row's whole leading slot. Reserved whether or
            // not a picture resolves — a card that shifted its text depending on whether an icon
            // was found would jitter as bitmaps arrive, which is the rule a notification card
            // already keeps. It centers against the two-line block rather than against either
            // line, because it stands for the row and not for the name.
            return Rect::new(
                row.x + TRACK_INSET,
                row.y + (row.height - APP_ICON) * 0.5,
                APP_ICON,
                APP_ICON,
            );
        }
        // A plateless report's mark is held off the row's own edge by [`REPORT_INSET`], the one
        // inset this row keeps at both ends. It sits further in than the heading above it: the
        // heading is a label on the section, while the report is its content, and content that
        // began at the same column as its own heading would read as a second heading. The badge
        // box's own inset belongs to the cards, whose plate it sits on.
        let plateless_report = controls.get(index).is_some_and(|control| {
            matches!(control.kind, ControlKind::Info { .. }) && !control.is_compact()
        });
        if plateless_report {
            return Rect::new(
                row.x + REPORT_INSET,
                row.y + (self.band(controls, index) - GLYPH_BOX) * 0.5,
                QUICK_ICON_WIDTH,
                GLYPH_BOX,
            );
        }
        Rect::new(
            row.x + 6.0,
            row.y + (self.band(controls, index) - GLYPH_BOX) * 0.5,
            GLYPH_BOX,
            GLYPH_BOX,
        )
    }

    /// How much of a row's right edge belongs to the control that opens its list.
    ///
    /// Taken from whatever the row's own control had, rather than added to the row's width: a
    /// panel whose rows were two widths depending on whether they hid something would read as
    /// two panels.
    fn section_inset(controls: &[Control], index: usize) -> f32 {
        match controls.get(index).and_then(|control| control.section) {
            Some(_) => CHEVRON_SIZE + CHEVRON_GAP,
            None => 0.0,
        }
    }

    /// The control that opens a row's list, when it heads one.
    /// The arrow that opens a list, on the rows that need one.
    ///
    /// A card does not: its whole body opens what it heads, so an arrow would be a second way to
    /// do one thing and a smaller target than the thing it duplicates.
    pub(crate) fn chevron(self, controls: &[Control], index: usize) -> Option<Rect> {
        let control = controls.get(index)?;
        control.section?;
        if card_state(control).is_some() {
            return None;
        }
        let row = self.row_for(controls, index);
        Some(Rect::new(
            row.x + row.width - TRACK_INSET - CHEVRON_SIZE,
            // Against the row it is in and not against what a row usually stands, which is the
            // same measure the badge and the mute beside it already take. The two agree on every
            // row that exists today — a section is headed by a card and a card is the ordinary
            // height — and they stop agreeing the moment one is not, with this one riding five
            // pixels high and the others where they belong.
            row.y + (row.height - CHEVRON_SIZE) * 0.5,
            CHEVRON_SIZE,
            CHEVRON_SIZE,
        ))
    }

    /// A slider's draggable track.
    pub(crate) fn track(self, controls: &[Control], index: usize) -> Rect {
        let row = self.row_for(controls, index);
        let left = self.glyph_for(controls, index);
        if is_detail_slider(self.tab, controls.get(index)) {
            let start = left.x + left.width + APP_CONTROL_GAP;
            let width = (row.x + row.width - TRACK_INSET - start).max(0.0);
            return Rect::new(
                start,
                row.y + (row.height - TRACK_HEIGHT) * 0.5,
                width,
                TRACK_HEIGHT,
            );
        }
        // Measured from the mark rather than from the row, so whatever inset put the mark where
        // it is carries the track's start with it and the two can never overlap.
        let start = left.x + left.width + TRACK_INSET * 0.5;
        if is_quick(controls.get(index)) {
            // Centered in the row, and running to its far edge — except where an arrow is
            // already sitting there. With no name and no reading to make room for, everything
            // after the mark is the level, but a track under a chevron would still be a track
            // that cannot be dragged along its last twenty pixels.
            //
            // That far edge is [`REPORT_INSET`], the same air the mark is held off by: the row is
            // plateless at both ends, so the inset it keeps is the whole of what separates the
            // level from the panel. Everything a press means — the handle, the fill and
            // [`Self::percent_at`] — is measured off this rectangle, so the shorter track is
            // read the same way it is drawn.
            let width =
                (row.x + row.width - REPORT_INSET - Self::section_inset(controls, index) - start)
                    .max(0.0);
            return Rect::new(
                start,
                row.y + (row.height - TRACK_HEIGHT) * 0.5,
                width,
                TRACK_HEIGHT,
            );
        }
        // A per-application level's track is the lower of its two lines and spans the whole text
        // column: the name is written above it and the track under it, so the two share one left
        // edge and one width. Nothing is subtracted for the reading, because the reading is on
        // the line above rather than beside the track.
        let column = self.app_column(controls, index);
        let (_, rail) = Self::app_lines(self.row_for(controls, index));
        Rect::new(
            column.x,
            rail.y + (rail.height - TRACK_HEIGHT) * 0.5,
            column.width,
            TRACK_HEIGHT,
        )
    }

    /// The column a per-application level writes and draws its track in: everything between the
    /// program's picture and the control that silences it.
    pub(crate) fn app_column(self, controls: &[Control], index: usize) -> Rect {
        let row = self.row_for(controls, index);
        let icon = self.glyph_for(controls, index);
        let start = icon.x + icon.width + APP_CONTROL_GAP;
        // What the row's trailing edge is already spending: the mute control and the air before
        // it, and whatever an arrow that opens a list takes. Subtracted rather than overlaid, so
        // the track cannot run under a control standing on top of it.
        let trailing = self
            .mute(controls, index)
            .map_or(0.0, |mute| mute.width + APP_CONTROL_GAP);
        let end = row.x + row.width - TRACK_INSET - trailing - Self::section_inset(controls, index);
        Rect::new(start, row.y, (end - start).max(0.0), row.height)
    }

    /// The two lines a per-application level stacks, centered in its row as one block.
    ///
    /// Returned together because they are one arrangement: the name line's height and the gap
    /// under it are what put the track where it is, and a caller that computed either alone would
    /// be free to disagree with the other about where the middle of the row is.
    fn app_lines(row: Rect) -> (Rect, Rect) {
        let block = APP_NAME_LINE + APP_LINE_GAP + APP_TRACK_LINE;
        let top = row.y + (row.height - block) * 0.5;
        (
            Rect::new(row.x, top, row.width, APP_NAME_LINE),
            Rect::new(
                row.x,
                top + APP_NAME_LINE + APP_LINE_GAP,
                row.width,
                APP_TRACK_LINE,
            ),
        )
    }

    /// The fixed box the percentage is written in, at the trailing end of the name's own line.
    ///
    /// Fixed for the reason [`VALUE_WIDTH`] gives: a reading that measured itself would move the
    /// name beside it every time the number gained a digit.
    pub(crate) fn app_value(self, controls: &[Control], index: usize) -> Rect {
        let column = self.app_column(controls, index);
        let (name_line, _) = Self::app_lines(self.row_for(controls, index));
        Rect::new(
            column.x + column.width - VALUE_WIDTH,
            name_line.y,
            VALUE_WIDTH.min(column.width),
            name_line.height,
        )
    }

    /// Where the program's name goes, and where what it is playing goes beside it.
    ///
    /// The two share one line and one budget. The name takes [`APP_NAME_SHARE`] of it and the
    /// subtitle what is left, each floored at [`APP_LABEL_FLOOR`] so a long name cannot squeeze
    /// its neighbour down to an ellipsis and nothing else. With nothing playing the name takes
    /// the whole budget rather than two thirds of it: there is no second label to leave room for,
    /// and a name cut short beside empty space reads as a bug.
    ///
    /// The name's box is its own estimated run rather than its whole share, so the subtitle
    /// follows the name instead of starting at a fixed column with a gap in front of it. Estimated
    /// because a scene is composed before the renderer has shaped anything — [`pill::CHAR_BUDGET`]
    /// is the shell's own answer to that, and the box is capped at the share either way, so an
    /// over-generous estimate costs a few pixels of gap and never an overlap.
    pub(crate) fn app_labels(
        self,
        controls: &[Control],
        index: usize,
        subtitle: bool,
    ) -> (Rect, Option<Rect>) {
        let column = self.app_column(controls, index);
        let (line, _) = Self::app_lines(self.row_for(controls, index));
        let value = self.app_value(controls, index);
        let budget = (value.x - APP_VALUE_GAP - column.x).max(0.0);
        if !subtitle {
            return (Rect::new(column.x, line.y, budget, line.height), None);
        }
        let shared = (budget - APP_LABEL_GAP).max(0.0);
        let mut name = (shared * APP_NAME_SHARE).max(APP_LABEL_FLOOR.min(shared));
        let mut trailing = (shared - name).max(0.0);
        if trailing < APP_LABEL_FLOOR {
            trailing = APP_LABEL_FLOOR.min(shared);
            name = (shared - trailing).max(0.0);
        }
        let run = controls
            .get(index)
            .map_or(0.0, |control| {
                control.label.chars().count() as f32 * pill::CHAR_BUDGET
            })
            .min(name);
        (
            Rect::new(column.x, line.y, run, line.height),
            Some(Rect::new(
                column.x + run + APP_LABEL_GAP,
                line.y,
                (shared - run).max(0.0),
                line.height,
            )),
        )
    }

    /// The control that silences one application, at its row's trailing edge.
    ///
    /// The shell's one glyph control, at the one measurement it is given everywhere else, and
    /// centered against the whole two-line block rather than against either line — it belongs to
    /// the row, not to the name or to the track.
    pub(crate) fn mute(self, controls: &[Control], index: usize) -> Option<Rect> {
        app_stream(controls.get(index))?;
        let row = self.row_for(controls, index);
        Some(Rect::new(
            row.x + row.width - TRACK_INSET - MUTE_SIZE,
            row.y + (row.height - MUTE_SIZE) * 0.5,
            MUTE_SIZE,
            MUTE_SIZE,
        ))
    }

    /// The rectangle a level answers a pointer in: its track, given enough height to be hit.
    ///
    /// Only where a drag *starts*, and where the wheel and the highlight apply. A drag already
    /// running follows the pointer by its x alone and leaves this behind, which is what lets the
    /// area be small without a slider slipping out from under the hand holding it.
    pub(crate) fn track_grab(self, controls: &[Control], index: usize) -> Rect {
        let track = self.track(controls, index);
        let height = TRACK_GRAB.max(track.height);
        Rect::new(
            track.x,
            track.y + (track.height - height) * 0.5,
            track.width,
            height,
        )
    }

    /// Where the handle sits for a level, so a press and the thing it drags agree on one place.
    pub(crate) fn handle(self, controls: &[Control], index: usize, value: u8) -> Rect {
        let track = self.track(controls, index);
        // The handle travels between the track's ends rather than over them: at nothing and at
        // full it is still wholly on the track, which is what makes both ends look reachable.
        let travel = (track.width - HANDLE_SIZE).max(0.0);
        Rect::new(
            track.x + travel * f32::from(value) / 100.0,
            track.y + (track.height - HANDLE_SIZE) * 0.5,
            HANDLE_SIZE,
            HANDLE_SIZE,
        )
    }

    /// A switch, right-aligned in its row.
    pub(crate) fn switch(self, controls: &[Control], index: usize) -> Rect {
        let row = self.row_for(controls, index);
        Rect::new(
            row.x + row.width - TRACK_INSET - SWITCH_WIDTH - Self::section_inset(controls, index),
            // Measured off the row, for the reason the chevron above is.
            row.y + (row.height - SWITCH_HEIGHT) * 0.5,
            SWITCH_WIDTH,
            SWITCH_HEIGHT,
        )
    }

    /// What the pointer is over, if anything.
    /// Every control the keyboard may land on, in the order the eye reads them.
    ///
    /// Built from the same geometry and in the same per-row priority [`Self::target_at`]
    /// resolves a press with, so pointing at the panel and walking it can never disagree about
    /// what a row offers. A test holds the two to that: every target this yields must hit-test
    /// back to itself.
    ///
    /// Scrolled-past rows are included. A walk that stopped at the fold could not reach the
    /// controls below it, and the caller scrolls the one it lands on back into view.
    pub(crate) fn targets(self, controls: &[Control]) -> Vec<ControlTarget> {
        let mut targets: Vec<ControlTarget> =
            Tab::ALL.into_iter().map(ControlTarget::Sidebar).collect();
        if self.tab == Tab::Home {
            targets.push(ControlTarget::Settings);
            if let Some(media) = self.media {
                targets.extend(
                    MediaButton::ALL
                        .into_iter()
                        .filter(|&b| media.controls.allows(b))
                        .map(ControlTarget::Media),
                );
            }
        } else if is_detail_tab(self.tab) && self.header_toggle_enabled {
            targets.push(ControlTarget::TabToggle);
        }
        if self.tab == Tab::Notifications {
            return targets;
        }
        for (index, control) in controls.iter().enumerate().take(self.rows) {
            if pressable_scan(control) {
                targets.push(ControlTarget::Glyph(index));
            }
            if self.chevron(controls, index).is_some() {
                targets.push(ControlTarget::Chevron(index));
            }
            if is_detail_slider(self.tab, Some(control)) && control.can_act() {
                targets.push(ControlTarget::Glyph(index));
            }
            // A slider's mark is decoration on Home; a switch's glyph is the switch.
            if matches!(control.kind, ControlKind::Switch { .. }) {
                targets.push(ControlTarget::Glyph(index));
            }
            // The audio cards' badges are the mute switches the reference wires them as, and
            // the Ethernet badge is its link toggle.
            if matches!(
                control.id,
                ControlId::Output | ControlId::Input | ControlId::Ethernet
            ) && matches!(control.kind, ControlKind::Info { .. })
            {
                targets.push(ControlTarget::Glyph(index));
            }
            match &control.kind {
                // A level with no hardware behind it offers no track: a walk that landed on it
                // would put the keyboard on a control that answers nothing.
                ControlKind::Slider { .. } if control.can_act() => {
                    targets.push(ControlTarget::Track(index));
                    // After the track, because that is the order the eye reads them in: the
                    // level runs across the row and the control that silences it sits at the end.
                    if self.mute(controls, index).is_some() {
                        targets.push(ControlTarget::Mute(index));
                    }
                }
                ControlKind::Slider { .. } => {}
                // A card's body opens what it heads whether the card switches or reports:
                // the reference's Ethernet, output and microphone cards all expand on a press.
                ControlKind::Switch { .. } | ControlKind::Info { .. }
                    if card_state(control).is_some() && control.section.is_some() =>
                {
                    targets.push(ControlTarget::Chevron(index));
                }
                ControlKind::Switch { .. } | ControlKind::Scan { .. } => {}
                ControlKind::Devices { options } => {
                    for option in 0..options.len() {
                        if self.remove(controls, index, option).is_some() {
                            targets.push(ControlTarget::Remove { row: index, option });
                        }
                        if self.device_action(controls, index, option).is_some() {
                            targets.push(ControlTarget::Option { row: index, option });
                        }
                    }
                }
                // The Bluetooth adapter's report is the one info row that answers a press:
                // its glyph flips whether this machine is visible, the reference's own toggle.
                ControlKind::Info { .. } if control.id == ControlId::BluetoothAdapter => {
                    targets.push(ControlTarget::Glyph(index));
                }
                ControlKind::Info { .. }
                | ControlKind::Empty { .. }
                | ControlKind::Heading
                // A question is a modal now, drawn on its own scrim by `super::prompt`. Nothing
                // puts one among the rows, and a row that appeared here would be a control behind
                // its own backdrop.
                | ControlKind::Prompt { .. } => {}
            }
        }
        // A card's body and its own chevron are the same control reached two ways, and the row
        // above may have offered one already.
        targets.dedup();
        targets
    }

    /// Which row a target belongs to, for scrolling it back into view.
    pub(crate) const fn target_row(target: ControlTarget) -> usize {
        match target {
            ControlTarget::Sidebar(_)
            | ControlTarget::TabToggle
            | ControlTarget::Settings
            | ControlTarget::Media(_)
            | ControlTarget::Notification(_) => 0,
            ControlTarget::Glyph(index)
            | ControlTarget::Chevron(index)
            | ControlTarget::Mute(index)
            | ControlTarget::Track(index) => index,
            ControlTarget::Entry { row, .. }
            | ControlTarget::Remove { row, .. }
            | ControlTarget::Option { row, .. } => row,
        }
    }

    fn target_line(controls: &[Control], target: ControlTarget) -> usize {
        let row = Self::target_row(target);
        let line = Self::line_of(controls, row).unwrap_or(0);
        match target {
            ControlTarget::Entry { option, .. }
            | ControlTarget::Remove { option, .. }
            | ControlTarget::Option { option, .. }
                if matches!(
                    controls.get(row).map(|control| &control.kind),
                    Some(ControlKind::Devices { .. })
                ) =>
            {
                line.saturating_add(option)
            }
            _ => line,
        }
    }

    /// Which line a row sits on, counting the way scrolling does.
    pub(crate) fn line_of(controls: &[Control], index: usize) -> Option<usize> {
        let mut line = 0;
        let mut group_lines = 0;
        for (at, column, _) in model::lines(controls) {
            if column == 0 && group_lines > 0 {
                line += group_lines;
                group_lines = 0;
            }
            if at == index {
                return Some(line);
            }
            group_lines = group_lines.max(match &controls[at].kind {
                ControlKind::Devices { options } => options.len(),
                _ => 1,
            });
        }
        None
    }

    pub(crate) fn target_at(self, x: f32, y: f32, controls: &[Control]) -> Option<ControlTarget> {
        if self.sidebar_pane().contains(x, y) {
            for tab in Tab::ALL {
                if self.sidebar_button(tab).contains(x, y) {
                    return Some(ControlTarget::Sidebar(tab));
                }
            }
            return None;
        }
        if self.tab == Tab::Home {
            if self.settings_button().contains(x, y) {
                return Some(ControlTarget::Settings);
            }
            if let Some(media) = self.media
                && self.media_card().contains(x, y)
            {
                return MediaButton::ALL
                    .into_iter()
                    .find(|&b| media.controls.allows(b) && self.media_button(b).contains(x, y))
                    .map(ControlTarget::Media);
            }
        } else if is_detail_tab(self.tab)
            && self.header_toggle_enabled
            && self.header_toggle().contains(x, y)
        {
            return Some(ControlTarget::TabToggle);
        }
        if self.tab == Tab::Notifications {
            return None;
        }
        for (index, control) in controls.iter().enumerate().take(self.rows) {
            // A row off the panel answers nothing. One that did would act on something the
            // person pressing could not see.
            if !self.is_visible(controls, index) {
                continue;
            }
            // Detail rows live inside the clipped detail viewport; ignore clicks above the divider.
            if self.row_in_detail_viewport(control)
                && !self
                    .detail_viewport(controls)
                    .is_none_or(|viewport| viewport.contains(x, y))
            {
                continue;
            }
            // An info row's glyph is decoration. Letting it resolve would light it up on hover
            // for a press that goes on to do nothing.
            // Checked before the row's own control: the two never overlap, but a chevron that
            // lost a tie would be unreachable on exactly the rows that hide the most.
            if pressable_scan(control)
                && wifi_scan_action(self.row_for(controls, index)).contains(x, y)
            {
                return Some(ControlTarget::Glyph(index));
            }
            if self
                .chevron(controls, index)
                .is_some_and(|chevron| chevron.contains(x, y))
            {
                return Some(ControlTarget::Chevron(index));
            }
            let detail_mute = is_detail_slider(self.tab, Some(control)) && control.can_act();
            let pressable = matches!(control.kind, ControlKind::Switch { .. });
            let mutes = matches!(
                control.id,
                ControlId::Output | ControlId::Input | ControlId::Ethernet
            ) && matches!(control.kind, ControlKind::Info { .. });
            if (pressable || mutes || detail_mute) && self.glyph_for(controls, index).contains(x, y)
            {
                return Some(ControlTarget::Glyph(index));
            }
            match &control.kind {
                // A level with no hardware behind it answers neither a press nor a drag, and
                // resolving to nothing is also what keeps the pointer from lighting on it.
                ControlKind::Slider { .. } if !control.can_act() => {}
                ControlKind::Slider { .. } => {
                    // Before the track, because the track's press band is the whole row's height
                    // and would otherwise swallow a control standing inside it.
                    if self
                        .mute(controls, index)
                        .is_some_and(|mute| mute.contains(x, y))
                    {
                        return Some(ControlTarget::Mute(index));
                    }
                    // A track is a thin band and hard to hit, so the whole row's height accepts a
                    // press anywhere along its length.
                    if self.track_grab(controls, index).contains(x, y) {
                        return Some(ControlTarget::Track(index));
                    }
                }
                ControlKind::Switch { .. } => {
                    // A card's body opens what it heads. The badge is checked above and wins, so
                    // the two gestures a card offers — turn this on, show me its details — are
                    // reachable without either one having to be aimed at a chevron.
                    if card_state(control).is_some() {
                        if control.section.is_some()
                            && self.card_body(controls, index).contains(x, y)
                        {
                            return Some(ControlTarget::Chevron(index));
                        }
                    } else if self.row_for(controls, index).contains(x, y) {
                        return Some(ControlTarget::Glyph(index));
                    }
                }
                ControlKind::Devices { options } => {
                    let viewport = self.detail_viewport(controls);
                    for option in 0..options.len() {
                        let entry = self.device(controls, index, option);
                        // The press itself is what the viewport bounds, not the card: the sliver
                        // of a cut card that is still on screen answers, and the half past the
                        // fold — which is drawn nowhere — does not.
                        //
                        // Forget and the primary action are separate pills. The name and state
                        // stay inert; the entry fallback exists only to paint pointer hover.
                        if !viewport.is_none_or(|viewport| viewport.contains(x, y)) {
                            continue;
                        }
                        if self
                            .remove(controls, index, option)
                            .is_some_and(|remove| remove.contains(x, y))
                        {
                            return Some(ControlTarget::Remove { row: index, option });
                        }
                        if self
                            .device_action(controls, index, option)
                            .is_some_and(|action| action.contains(x, y))
                        {
                            return Some(ControlTarget::Option { row: index, option });
                        }
                        if entry.contains(x, y) {
                            return Some(ControlTarget::Entry { row: index, option });
                        }
                    }
                }
                // Nothing on an info row answers a press — except the Bluetooth adapter's
                // glyph, which flips whether this machine is visible, the reference's own
                // toggle. An empty card has even less: it exists to say a list found nothing.
                ControlKind::Info { .. } if control.id == ControlId::BluetoothAdapter => {
                    let glyph = self.glyph_for(controls, index);
                    if glyph.contains(x, y) {
                        return Some(ControlTarget::Glyph(index));
                    }
                }
                // An info CARD is as pressable as a switch card: its body opens its section,
                // exactly as the reference's Ethernet, output and microphone cards expand.
                ControlKind::Info { .. }
                    if card_state(control).is_some()
                        && control.section.is_some()
                        && self.card_body(controls, index).contains(x, y) =>
                {
                    return Some(ControlTarget::Chevron(index));
                }
                ControlKind::Info { .. }
                | ControlKind::Empty { .. }
                | ControlKind::Heading
                | ControlKind::Scan { .. }
                // A question is a modal, and `super::prompt` resolves its own presses against its
                // own dialog. Nothing puts one among the rows.
                | ControlKind::Prompt { .. } => {}
            }
        }
        None
    }

    /// A card's body: everything right of its badge.
    ///
    /// Starts past the badge rather than under it so the two never contend. qsrice draws the same
    /// boundary by giving its body area a left margin of the icon plus its padding; the reason is
    /// the same either way — a press meant for a toggle must not open a list instead.
    pub(crate) fn card_body(self, controls: &[Control], index: usize) -> Rect {
        let row = self.row_for(controls, index);
        let badge = self.glyph_for(controls, index);
        let left = badge.x + badge.width;
        Rect::new(left, row.y, (row.x + row.width - left).max(0.0), row.height)
    }

    /// The percentage a press at `x` on a row's track asks for.
    pub(crate) fn percent_at(self, controls: &[Control], index: usize, x: f32) -> u8 {
        let track = self.track(controls, index);
        if track.width <= 0.0 {
            return 0;
        }
        let ratio = ((x - track.x) / track.width).clamp(0.0, 1.0);
        (ratio * 100.0).round() as u8
    }
}

/// Draws the panel.
/// Everything one frame of the panel draws.
///
/// A struct rather than nine positional arguments: four of them are optional and three of those
/// are the same type, so a caller swapping two would compile and simply draw the wrong thing.
pub(crate) struct View<'a> {
    pub controls: &'a [Control],
    /// Which list is showing, so its own control can point the other way.
    pub open: Option<Section>,
    pub pointer_hover: Option<ControlTarget>,
    pub keyboard_focus: Option<ControlTarget>,
    /// How far through one turn a scan indicator is, from zero to one. Supplied by the host,
    /// which has the clock: whether an adapter is scanning is a fact about the machine, and how
    /// far round the dot has got is a fact about this frame.
    pub spin: f32,
    pub avatar: Option<&'a std::path::Path>,
    pub name: Option<&'a str>,
    pub uptime: Option<&'a str>,
    pub theme: &'a Theme,
    pub scroll: usize,
    /// The question standing in front of the panel, when one is open.
    ///
    /// Not a row: a password is asked for on its own scrim, and everything under it stops
    /// answering. Drawn last, so nothing on the panel can paint over its dialog.
    pub prompt: Option<PromptView<'a>>,
    pub width: i32,
    pub height: i32,
    /// The screen x the panel centers itself on: the middle of the bar module that opened it.
    pub anchor_x: f32,
    /// Where the bar that opened this panel ends, given by that bar.
    pub bar_bottom: f32,
}

#[cfg(test)]
pub(crate) fn compose(view: View<'_>) -> OverlayScene {
    compose_in(view, Language::En, None)
}

pub(crate) struct MediaView<'a> {
    pub state: &'a NowPlaying,
    pub elapsed: Option<f64>,
}

/// Notification status reflected on the left sidebar icon regardless of active tab.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct SidebarIndicators {
    pub dnd_enabled: bool,
    pub unread_count: usize,
}

#[cfg(test)]
pub(crate) fn compose_in(
    view: View<'_>,
    language: Language,
    media: Option<MediaView<'_>>,
) -> OverlayScene {
    compose_tab(
        view,
        Tab::Home,
        language,
        None,
        media,
        None,
        SidebarIndicators::default(),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn compose_tab(
    view: View<'_>,
    tab: Tab,
    language: Language,
    tab_header: Option<&TabHeader>,
    media: Option<MediaView<'_>>,
    notifications: Option<NotificationsView<'_>>,
    sidebar: SidebarIndicators,
) -> OverlayScene {
    let View {
        controls,
        open,
        pointer_hover,
        keyboard_focus,
        spin,
        avatar,
        name,
        uptime,
        theme,
        prompt,
        width,
        height,
        ..
    } = view;
    let effective_open = if tab == Tab::Home {
        open
    } else {
        tab.section()
    };
    let layout = Layout::anchored_with(
        width,
        height,
        view.anchor_x,
        view.bar_bottom,
        tab,
        effective_open,
        controls,
        view.scroll,
    )
    .with_header_toggle(tab_header.is_some_and(TabHeader::has_enabled_toggle))
    .with_media(
        controls,
        height,
        view.scroll,
        media.as_ref().map(|m| m.state),
    )
    .with_language(language);
    let colors = Colors::resolve(&theme.palette);
    let mut scene = OverlayScene::default();

    let mut panel = RoundedRect::new(layout.panel, CornerRadii::all(PANEL_RADIUS), colors.panel);
    // The reference outlines the panel: it floats over arbitrary wallpaper, and a hairline is
    // what separates it from a background that happens to share its tone.
    panel.border = Some(Border {
        width: 1.0,
        color: colors.panel_border,
    });
    scene.shapes.push(panel);
    draw_sidebar(
        &mut scene,
        layout,
        tab,
        sidebar,
        &theme.palette,
        pointer_hover,
        keyboard_focus,
    );

    if tab == Tab::Notifications {
        let view = notifications.unwrap_or(NotificationsView {
            available: false,
            dnd_enabled: sidebar.dnd_enabled,
            records: &[],
            images: &[],
            geometries: &[],
            scroll_offset: 0.0,
        });
        notifications::draw(
            &mut scene,
            layout,
            view,
            theme,
            language,
            pointer_hover,
            keyboard_focus,
        );
        draw_prompt(&mut scene, width, height, prompt, language);
        return scene;
    }

    let has_user_name = if tab == Tab::Home {
        // The card the panel opens with, on the rung a card sits on rather than the panel's own
        // floor — it is a thing on the panel, not part of it.
        let card = layout.header_card();
        scene.shapes.push(RoundedRect::new(
            card,
            CornerRadii::all(ROW_RADIUS),
            colors.row,
        ));

        let settings_bounds = layout.settings_button();
        let settings_hovered = pointer_hover == Some(ControlTarget::Settings);
        let settings_focused = keyboard_focus == Some(ControlTarget::Settings);
        let settings_lit = settings_hovered || settings_focused;
        let settings_fill = if settings_lit {
            colors.control.hover
        } else {
            colors.panel
        };
        let mut settings_shape = control::circle(settings_bounds, settings_fill);
        if settings_focused {
            settings_shape.border = Some(Border {
                width: 2.0,
                color: colors.accent,
            });
        }
        scene.shapes.push(settings_shape);
        scene.icon_glyphs.push(OverlayIconGlyph {
            content: GLYPH_SETTINGS.to_owned(),
            visual_bounds: settings_bounds,
            style: TextStyle::new(
                FontStack::SYMBOLS,
                SETTINGS_GLYPH_SIZE,
                colors.control.mark(settings_lit),
            ),
        });

        // The picture keeps a fixed place whether or not it is there, so the name beside it starts
        // at the same offset on a machine that has set one and a machine that has not.
        let avatar_bounds = Rect::new(
            card.x + PANEL_PADDING,
            card.y + (card.height - AVATAR_SIZE) * 0.5,
            AVATAR_SIZE,
            AVATAR_SIZE,
        );
        // The ring is drawn under the picture and slightly larger, so it reads as an edge around a
        // circle rather than as a border cutting into it.
        scene.shapes.push(RoundedRect::new(
            Rect::new(
                avatar_bounds.x - AVATAR_RING,
                avatar_bounds.y - AVATAR_RING,
                AVATAR_SIZE + AVATAR_RING * 2.0,
                AVATAR_SIZE + AVATAR_RING * 2.0,
            ),
            CornerRadii::all(AVATAR_SIZE * 0.5 + AVATAR_RING),
            colors.accent,
        ));
        if let Some(avatar) = avatar {
            scene.images.push(OverlayImage {
                source: avatar.to_path_buf(),
                pixels: None,
                bounds: avatar_bounds,
                // A full corner radius on a square is a circle, which is how every other shell draws
                // a person rather than a picture.
                corner_radius: AVATAR_SIZE * 0.5,
                opacity: 1.0,
            });
        } else {
            // No picture is still a person. A filled circle keeps the card's shape rather than
            // leaving the ring around a hole.
            scene.shapes.push(RoundedRect::new(
                avatar_bounds,
                CornerRadii::all(AVATAR_SIZE * 0.5),
                colors.track,
            ));
        }

        let text_x = avatar_bounds.x + AVATAR_SIZE + PANEL_PADDING;
        let text_width = (settings_bounds.x - ROW_GAP - text_x).max(0.0);
        // A machine that cannot say how long it has been up leaves this card with one line, and that
        // line centers beside the picture rather than staying where the first of two sat.
        let (name_baseline, uptime_baseline) =
            stacked_baselines(card, USER_NAME_SIZE, uptime.map(|_| USER_UPTIME_SIZE));
        let text_column = Rect::new(text_x, card.y, text_width, card.height);
        scene.text.push(text(
            name.unwrap_or("Logged in"),
            text_column,
            name_baseline,
            USER_NAME_SIZE,
            colors.text,
            TextAlignment::Start,
        ));
        if let Some((uptime, baseline)) = uptime.zip(uptime_baseline) {
            scene.text.push(text(
                uptime,
                text_column,
                baseline,
                USER_UPTIME_SIZE,
                colors.text_muted,
                TextAlignment::Start,
            ));
        }

        if controls.is_empty() && layout.media.is_none() {
            let content = layout.content_pane();
            scene.text.push(text(
                "Nothing to control here",
                content,
                content.y + content.height * 0.5,
                LABEL_SIZE,
                colors.text_muted,
                TextAlignment::Center,
            ));
        }
        name.is_some()
    } else {
        let fallback_header = TabHeader {
            title: tab.label(),
            subtitle: None,
            accessory: HeaderAccessory::None,
        };
        let header_model = tab_header.unwrap_or(&fallback_header);
        draw_detail_header(
            &mut scene,
            layout,
            header_model,
            colors,
            pointer_hover,
            keyboard_focus,
        );
        false
    };

    if is_detail_empty_state(tab, controls) {
        draw_detail_empty_state(&mut scene, layout, controls, colors);
    } else {
        for index in 0..controls.len() {
            // Nothing off the panel is drawn. Overlay text carries no clip, so a row that started
            // above the fold would paint its name straight across the card at the top.
            if layout.is_visible(controls, index) {
                let shapes_before = scene.shapes.len();
                let text_before = scene.text.len();
                let rotated_before = scene.rotated_icon_glyphs.len();
                let icons_before = scene.icons.len();
                draw_row(
                    &mut scene,
                    layout,
                    index,
                    controls,
                    RowPaint {
                        open: effective_open,
                        pointer_hover,
                        keyboard_focus,
                        colors,
                        spin,
                    },
                );
                if let Some(viewport) = layout.detail_viewport(controls)
                    && layout.row_in_detail_viewport(&controls[index])
                {
                    // Everything a row draws is confined by one rect, so a card is never partly
                    // present and partly missing. Surfaces, words and glyphs alike are cut per pixel
                    // at the same edge: a card the fold crosses shows its top strip — part of its
                    // plate, part of its mark, part of its name, part of its action pill and part of
                    // the word inside it — which is what says there is more below.
                    for shape in &mut scene.shapes[shapes_before..] {
                        shape.clip = Some(Clip {
                            bounds: viewport,
                            radii: CornerRadii::all(0.0),
                        });
                    }
                    let confined = scene.text.split_off(text_before);
                    scene
                        .confined_text
                        .extend(confined.into_iter().map(|item| (viewport, item)));
                    let rotated = scene.rotated_icon_glyphs.split_off(rotated_before);
                    scene
                        .clipped_icon_glyphs
                        .extend(rotated.into_iter().map(|glyph| (viewport, glyph)));
                    // A row's picture is cut at the same edge as everything else in it. Left whole it
                    // was drawn wherever its bounds landed — which for the last row of the list is
                    // past the bottom of the panel, an application's logo floating on the desktop
                    // under a card that had already been cut off.
                    for icon in &mut scene.icons[icons_before..] {
                        icon.clip = Some(viewport);
                    }
                }
            }
        }
    }
    translate_scene_runs(&mut scene, language, has_user_name);
    if tab == Tab::Home
        && let Some(media) = media.filter(|_| layout.media.is_some())
    {
        media::draw(
            &mut scene,
            layout,
            media,
            colors,
            pointer_hover,
            keyboard_focus,
        );
    }
    draw_prompt(&mut scene, width, height, prompt, language);
    scene
}

/// Whole-tab off/disconnected/unavailable state inside a detail tab: drawn cleanly centered
/// in the viewport without a card box, matching the Notifications tab's empty state.
fn is_detail_empty_state(tab: Tab, controls: &[Control]) -> bool {
    is_detail_tab(tab)
        && controls.len() == 1
        && matches!(controls[0].kind, ControlKind::Empty { .. })
}

fn draw_detail_empty_state(
    scene: &mut OverlayScene,
    layout: Layout,
    controls: &[Control],
    colors: Colors,
) {
    let Some(control) = controls.first() else {
        return;
    };
    if !matches!(control.kind, ControlKind::Empty { .. }) {
        return;
    }
    let vp = layout.scroll_viewport(controls);
    let mid_y = vp.y + vp.height * 0.48;
    let col_x = vp.x + EMPTY_STATE_INSET;
    let col_width = (vp.width - EMPTY_STATE_INSET * 2.0).max(0.0);
    let connected = control.label == "Connected";

    if !control.glyph.is_empty() {
        let icon_box = Rect::new(
            vp.x + (vp.width - EMPTY_STATE_ICON_BOX) * 0.5,
            mid_y - 38.0,
            EMPTY_STATE_ICON_BOX,
            EMPTY_STATE_ICON_BOX,
        );
        let icon_color = if connected {
            colors.accent
        } else {
            colors.text_muted
        };
        scene.clipped_icon_glyphs.push((
            vp,
            OverlayRotatedIconGlyph::new(
                OverlayIconGlyph {
                    content: control.glyph.to_owned(),
                    visual_bounds: icon_box,
                    style: TextStyle::new(FontStack::SYMBOLS, EMPTY_STATE_ICON_SIZE, icon_color),
                },
                0.0,
            ),
        ));
    }

    let mut title = text(
        &control.label,
        Rect::new(col_x, vp.y, col_width, vp.height),
        mid_y + 18.0,
        EMPTY_STATE_TITLE_SIZE,
        if connected {
            colors.text
        } else {
            colors.text_muted
        },
        TextAlignment::Center,
    );
    if connected {
        title.style = title
            .style
            .with_weight(crate::shared::ui::FontWeight::Semibold);
    }
    scene.confined_text.push((vp, title));
}

fn draw_detail_header(
    scene: &mut OverlayScene,
    layout: Layout,
    header_model: &TabHeader,
    colors: Colors,
    pointer_hover: Option<ControlTarget>,
    keyboard_focus: Option<ControlTarget>,
) {
    let header = layout.tab_header();
    let right_slot = match &header_model.accessory {
        HeaderAccessory::Toggle { .. } => SWITCH_WIDTH + 12.0,
        HeaderAccessory::Reading { .. } => HEADER_READING_WIDTH + 8.0,
        HeaderAccessory::None => 0.0,
    };
    let text_col = Rect::new(
        header.x,
        header.y,
        (header.width - right_slot).max(0.0),
        header.height,
    );
    // Keep the title baseline pinned to one fixed position across every detail tab — matching
    // Notifications' `header.y + 20.0` — so the title never jumps vertically when a subtitle
    // loads asynchronously or is absent.
    let title_baseline = header.y + 20.0;
    let subtitle_baseline = header.y + 36.0;
    let mut title = text(
        header_model.title,
        text_col,
        title_baseline,
        TAB_TITLE_SIZE,
        colors.text,
        TextAlignment::Start,
    );
    title.style = title
        .style
        .with_weight(crate::shared::ui::FontWeight::Semibold);
    scene.text.push(title);
    if let Some(subtitle) = header_model.subtitle.as_deref() {
        scene.text.push(text(
            subtitle,
            text_col,
            subtitle_baseline,
            SUBTITLE_SIZE,
            colors.text_muted,
            TextAlignment::Start,
        ));
    }
    match &header_model.accessory {
        HeaderAccessory::Toggle { on, enabled } => {
            let bounds = layout.header_toggle();
            let hovered = *enabled && pointer_hover == Some(ControlTarget::TabToggle);
            let focused = *enabled && keyboard_focus == Some(ControlTarget::TabToggle);
            let on_track = if *enabled {
                colors.accent
            } else {
                colors.slider_track
            };
            let on_thumb = if *enabled {
                colors.on_accent
            } else {
                colors.text_muted
            };
            let mut switch = ToggleSwitch::new(
                bounds,
                *on,
                on_track,
                colors.slider_track,
                on_thumb,
                colors.text_muted,
            )
            .hovered(hovered, colors.control);
            if focused {
                switch.track.border = Some(Border {
                    width: 2.0,
                    color: colors.accent,
                });
            }
            scene.shapes.push(switch.track);
            scene.shapes.push(switch.thumb);
        }
        HeaderAccessory::Reading {
            text: reading,
            active,
        } => {
            let box_rect = Rect::new(
                header.x + header.width - HEADER_READING_WIDTH,
                header.y,
                HEADER_READING_WIDTH,
                header.height,
            );
            let mut run = text(
                reading,
                box_rect,
                box_rect.text_baseline(LABEL_SIZE),
                LABEL_SIZE,
                if *active {
                    colors.accent
                } else {
                    colors.text_muted
                },
                TextAlignment::End,
            );
            run.style = run
                .style
                .with_weight(crate::shared::ui::FontWeight::Semibold);
            scene.text.push(run);
        }
        HeaderAccessory::None => {}
    }
    scene.shapes.push(RoundedRect::new(
        Rect::new(header.x, header.y + header.height + 6.0, header.width, 1.0),
        CornerRadii::all(0.0),
        colors.panel_border,
    ));
}

fn draw_sidebar(
    scene: &mut OverlayScene,
    layout: Layout,
    active_tab: Tab,
    indicators: SidebarIndicators,
    palette: &Palette,
    pointer_hover: Option<ControlTarget>,
    keyboard_focus: Option<ControlTarget>,
) {
    scene.shapes.push(RoundedRect::new(
        Rect::new(
            layout.panel.x + SIDEBAR_WIDTH,
            layout.panel.y + PANEL_PADDING,
            1.0,
            (layout.panel.height - PANEL_PADDING * 2.0).max(0.0),
        ),
        CornerRadii::all(0.0),
        palette.border,
    ));

    let choice = role::ChoiceColors::resolve(palette);
    for tab in Tab::ALL {
        let bounds = layout.sidebar_button(tab);
        let active = tab == active_tab;
        let hovered = pointer_hover == Some(ControlTarget::Sidebar(tab));
        let focused = keyboard_focus == Some(ControlTarget::Sidebar(tab));
        let (fill, ink) = choice.tab(active, hovered, palette.text_muted);

        if active || hovered || focused {
            scene.shapes.push(control::focused(
                RoundedRect::new(bounds, CornerRadii::all(SIDEBAR_RADIUS), fill),
                focused,
                choice.focus_color(active, hovered),
            ));
        }

        let glyph = if tab == Tab::Notifications && indicators.dnd_enabled {
            notifications::DND_GLYPH
        } else {
            tab.glyph()
        };
        scene.icon_glyphs.push(OverlayIconGlyph {
            content: glyph.to_owned(),
            visual_bounds: bounds,
            style: TextStyle::new(FontStack::SYMBOLS, SIDEBAR_ICON_SIZE, ink),
        });

        if tab == Tab::Notifications && indicators.unread_count > 0 {
            let dot = Rect::new(
                bounds.x + bounds.width - SIDEBAR_BADGE_SIZE - 3.0,
                bounds.y + 3.0,
                SIDEBAR_BADGE_SIZE,
                SIDEBAR_BADGE_SIZE,
            );
            scene.shapes.push(RoundedRect::new(
                dot,
                CornerRadii::all(SIDEBAR_BADGE_SIZE * 0.5),
                if active || hovered {
                    ink
                } else {
                    palette.primary
                },
            ));
        }
    }
}

fn translate_scene_runs(scene: &mut OverlayScene, language: Language, skip_first_text: bool) {
    if matches!(language, Language::En) {
        return;
    }
    for (idx, run) in scene.text.iter_mut().enumerate() {
        if (skip_first_text && idx == 0) || run.style.font_stack != FontStack::UI {
            continue;
        }
        run.content = translate_control_text(language, &run.content);
    }
    for (_, run) in &mut scene.confined_text {
        if run.style.font_stack != FontStack::UI {
            continue;
        }
        run.content = translate_control_text(language, &run.content);
    }
}

/// Puts the open question in front of everything the panel just drew.
///
/// Last, and unconditionally: the scrim is what makes the panel unreachable, and a scrim drawn
/// under a row would leave that row lit and pressable through it.
fn draw_prompt(
    scene: &mut OverlayScene,
    width: i32,
    height: i32,
    prompt: Option<PromptView<'_>>,
    language: Language,
) {
    if let Some(prompt) = prompt {
        prompt::compose_in(scene, width, height, prompt, language);
    }
}

/// Whether a control is a quick level: a mark and a track, with no name and no reading.
///
/// The two at the top of the panel are the only ones. A level buried in a section still gets its
/// name, because down there it is one of several and the name is what tells them apart.
fn is_quick(control: Option<&Control>) -> bool {
    control.is_some_and(|control| {
        matches!(
            control.id,
            ControlId::OutputVolume
                | ControlId::Brightness
                | ControlId::OutputLevel
                | ControlId::InputVolume
        ) && matches!(control.kind, ControlKind::Slider { .. })
    })
}

/// Master level slider displayed inside its own card on the `Sound` or `Microphone` tab.
fn is_detail_slider(tab: Tab, control: Option<&Control>) -> bool {
    is_detail_tab(tab)
        && control.is_some_and(|control| {
            matches!(control.id, ControlId::OutputLevel | ControlId::InputVolume)
                && matches!(control.kind, ControlKind::Slider { .. })
        })
}

/// Full-width non-compact toggle switch card inside a detail tab (e.g. Bluetooth `Discoverable`).
fn is_detail_switch(tab: Tab, control: Option<&Control>) -> bool {
    is_detail_tab(tab)
        && control.is_some_and(|control| {
            matches!(control.kind, ControlKind::Switch { .. }) && card_state(control).is_none()
        })
}

/// The program behind a level, when the level belongs to one.
///
/// The one question that tells a per-application row from every other slider, asked in one place
/// so the geometry, the hit test and the drawing cannot answer it three ways.
fn app_stream(control: Option<&Control>) -> Option<&model::AppStream> {
    match control?.kind {
        ControlKind::Slider { ref app, .. } => app.as_ref(),
        _ => None,
    }
}

/// The line a card draws under its name, or nothing when the control is not drawn as a card.
///
/// Only a compact switch is: it is one fact with two states, which is exactly what a name over a
/// state reads as. A level says its state with its own track and a device list says it by which
/// entry is filled, so neither wants a sentence repeating it.
fn card_state(control: &Control) -> Option<&str> {
    if !control.is_compact() {
        return None;
    }
    match &control.kind {
        ControlKind::Switch { state, .. } => Some(state),
        // A compact report reads as a card too. It has one fact and two ways of being — the
        // link is up or it is not — which is the same shape a switch has, minus the pressing.
        ControlKind::Info { state, .. } => Some(state),
        _ => None,
    }
}

/// The trailing word a device entry offers, spelled as the reference spells it.
///
/// One place rather than one match in the layout and another in the drawing: the pill is sized by
/// this word, so a second spelling of it would be a pill measured for a word nobody draws.
/// The word a device row's trailing control speaks.
///
/// Crate-visible so the panel's own tests can assert what a device in a given state actually
/// offers: the group it lands in, the word on its control and whether it can be forgotten are
/// three decisions taken in three files, and the only way to see the flow is to read all three
/// together.
pub(crate) fn action_word(device: &DeviceOption) -> &'static str {
    match (device.action, device.is_default) {
        (RowAction::Pick, true) => "Active",
        (RowAction::Pick, false) => "Use",
        (RowAction::Switch, true) => "Disable",
        (RowAction::Switch, false) => "Enable",
        (RowAction::Link { .. }, true) => "Disconnect",
        (RowAction::Link { pair: true }, false) => "Pair",
        (RowAction::Link { pair: false }, false) => "Connect",
        // Taken from the shared pill rather than spelled here: the question this panel opens says
        // the same thing on its accepting answer while its own attempt is out.
        (RowAction::Busy, _) => pill::WAITING,
    }
}

/// Where a name and the reading under it go so that the block they make centers in `within`.
///
/// One rule for every row that stacks the two, and for every one of them that has only the name
/// to draw: alone the name lands exactly where [`Rect::text_baseline`] puts one line, and with a
/// reading the pair straddles the same middle without the distance between them changing. A
/// disconnected adapter has no address to show, and its lone interface name must not stay where
/// the first of two lines was — that leaves it sitting in the row's top half.
///
/// The row's height is the caller's and is never touched here. Every row height in this panel is
/// a fixed constant, so a block that grew its own row would move everything below it.
fn stacked_baselines(within: Rect, title: f32, detail: Option<f32>) -> (f32, Option<f32>) {
    let centered = within.text_baseline(title);
    let Some(detail) = detail else {
        return (centered, None);
    };
    // Half the reading's own advance either side of the single-line center, which is what puts
    // the pair's ink where one line's ink would have been.
    let advance = TITLE_GAP + detail;
    (centered - advance * 0.5, Some(centered + advance * 0.5))
}

/// What one frame draws a row with, as opposed to what the row is.
///
/// Bundled because the four travel together to every row and none of them is a property of the
/// row itself: which list is unfolded, where the pointer is, the tones in force, and how far
/// through its turn anything still working is.
#[derive(Debug, Clone, Copy)]
struct RowPaint {
    open: Option<Section>,
    pointer_hover: Option<ControlTarget>,
    keyboard_focus: Option<ControlTarget>,
    colors: Colors,
    /// How far through one turn a scan indicator is, from zero to one.
    spin: f32,
}

/// The circle that rescans, right-aligned in the heading it shares.
///
/// Whether a scan row answers a press right now, which is always.
///
/// Both, in either state — the same mark, in the same place, for the two ways a radio can be
/// asked to look around. What a press means is the difference and it lives in `press_intent`:
/// one stops what it started, the other asks again for something that cannot be stopped. A
/// control that answered nothing for the second and a half its mark was turning was a control
/// that looked broken exactly while it was working.
fn pressable_scan(control: &Control) -> bool {
    matches!(control.kind, ControlKind::Scan { .. })
}

/// Sized to exactly what a notification card's own controls measure. The two are the same kind of
/// thing — a mark on a circle that answers a press — and a control two pixels off another one
/// reads as a near miss rather than as a match.
fn wifi_scan_action(row: Rect) -> Rect {
    let size = CONTROL_SIZE;
    Rect::new(
        // Held off the edge by what every other trailing control is held off by. It used to sit
        // flush against it, alone among them in touching the side of the panel.
        row.x + row.width - TRACK_INSET - size,
        row.y + (row.height - size) * 0.5,
        size,
        size,
    )
}

/// One application's own level, which is the panel's only two-line control.
///
/// Its shape is the reference's: the program's picture at the leading edge, its name and what it
/// is playing sharing a line with the reading, its track directly under those words, and the
/// control that silences it standing at the trailing edge against the whole block. Every measure
/// comes from [`Layout`], so what answers a press is what was drawn.
/// What a level's knob is filled with, in one place because there are two families of level and
/// one slider style between them.
///
/// Pointed at, it answers the pointer before it answers its own state — the rule the mute beside
/// it already follows. Silenced, it goes quiet rather than dark, which is what the fill beside it
/// does. Otherwise it is the panel's ground.
fn knob_fill(colors: Colors, muted: bool, hovered: bool) -> Color {
    match (muted, hovered) {
        (_, true) => colors.control.hover,
        (true, false) => colors.text_muted,
        (false, false) => colors.panel,
    }
}

fn draw_app_level(
    scene: &mut OverlayScene,
    layout: Layout,
    index: usize,
    all: &[Control],
    app: &model::AppStream,
    paint: RowPaint,
) {
    let RowPaint {
        pointer_hover,
        keyboard_focus,
        colors,
        ..
    } = paint;
    let highlighted = |target| pointer_hover == Some(target) || keyboard_focus == Some(target);
    let control = &all[index];
    let ControlKind::Slider { value, muted, .. } = control.kind else {
        return;
    };

    // The picture, in a slot that is there whether or not one resolves. A row that reserved its
    // leading space only when a bitmap arrived would move its own words as the icons load, which
    // is the rule a notification card already keeps for the same reason.
    let slot = layout.glyph_for(all, index);
    let bitmap = app.icon.as_ref().map(|icon| BitmapIconSlot {
        desktop_entry: icon.desktop_entry.clone(),
        icon_name: icon.icon_name.clone(),
    });
    if let Some(bitmap) = bitmap.clone() {
        scene.icon_requests.push(BitmapIconRequest {
            bitmap,
            width: slot.width,
            height: slot.height,
        });
    }
    scene.icons.push(OverlayIcon {
        bitmap,
        pixels: None,
        bounds: slot,
        // Nothing resolved is still a row about an application. The generic mark reads in the
        // muted ink rather than in the row's own: it is standing in for a picture, not saying
        // anything the picture would not have said.
        clip: None,
        fallback: OverlayIconGlyph {
            content: control.glyph.to_owned(),
            visual_bounds: slot,
            style: TextStyle::new(FontStack::SYMBOLS, BADGE_GLYPH_SIZE, colors.text_muted),
        },
    });

    let (name_bounds, subtitle_bounds) = layout.app_labels(all, index, app.subtitle.is_some());
    let mut name = text(
        &control.label,
        name_bounds,
        name_bounds.text_baseline(CARD_TITLE_SIZE),
        CARD_TITLE_SIZE,
        colors.text,
        TextAlignment::Start,
    );
    // The program is the subject of its own row, exactly as a card's name is of its card.
    name.style = name
        .style
        .with_weight(crate::shared::ui::FontWeight::Semibold);
    scene.text.push(name);
    if let Some((subtitle, bounds)) = app.subtitle.as_deref().zip(subtitle_bounds) {
        scene.text.push(text(
            subtitle,
            bounds,
            // Centered in the same line the name is, so the two sit on one optical middle rather
            // than on one baseline — a 12px run sharing a 14px run's baseline reads as having
            // slipped.
            bounds.text_baseline(VALUE_SIZE),
            VALUE_SIZE,
            colors.text_muted,
            TextAlignment::Start,
        ));
    }
    let reading = layout.app_value(all, index);
    scene.text.push(text(
        &format!("{value}%"),
        reading,
        reading.text_baseline(VALUE_SIZE),
        VALUE_SIZE,
        colors.text_muted,
        TextAlignment::End,
    ));

    // The same track and the same knob the quick levels at the top of the panel are drawn with,
    // from the same constants: this is one control, and a mixer whose sliders looked unlike the
    // volume slider two sections up would be saying they do different kinds of thing.
    let track = layout.track(all, index);
    scene.shapes.push(RoundedRect::new(
        track,
        CornerRadii::all(track.height * 0.5),
        colors.slider_track,
    ));
    let handle = layout.handle(all, index, value);
    // The fill stops under the handle rather than at the value, so the two meet instead of the
    // fill running out from beneath a knob that is still moving.
    let filled = handle.x + handle.width * 0.5 - track.x;
    if filled > 0.0 {
        scene.shapes.push(RoundedRect::new(
            Rect::new(track.x, track.y, filled, track.height),
            CornerRadii::all(track.height * 0.5),
            // Silenced, the level is still set — it is just not coming out. The fill goes quiet
            // rather than away, which is what the quick levels already do and what keeps the
            // value the user gets back on unmute visible while it is off.
            if muted {
                colors.text_muted
            } else {
                colors.accent
            },
        ));
    }
    // The panel's own ground at rest, and the hover tone under the pointer.
    //
    // The ground rather than the raised surface the round controls sit on, because a knob is not
    // a button standing on the panel — it is the panel showing through the track, which is what
    // makes the accent either side of it read as how far the level has come. It was drawn in the
    // text tone before, which is the one colour here that means words: a near-white disc riding
    // an accent fill read as a gap rather than as the thing that moves along it, and it said
    // nothing at all when the pointer arrived on it.
    let knob_hovered = highlighted(ControlTarget::Track(index));
    let mut knob = RoundedRect::new(
        handle,
        CornerRadii::all(HANDLE_SIZE * 0.5),
        knob_fill(colors, muted, knob_hovered),
    );
    // The accent ring is what ties the knob to the fill it rides on.
    if !muted {
        knob.border = Some(Border {
            width: 1.0,
            color: colors.accent,
        });
    }
    scene.shapes.push(knob);

    if let Some(mute) = layout.mute(all, index) {
        let hovered = highlighted(ControlTarget::Mute(index));
        // A mute somebody pressed is a toggle that is on, and this panel draws an engaged toggle
        // in the accent everywhere else — a lit card badge, a filled switch. So the control wears
        // the accent and its mark the accent's own foreground. Under the pointer it gives way to
        // the shared hover pair, because a control being pointed at has to answer the pointer
        // before it answers its own state.
        scene.shapes.push(control::circle(
            mute,
            if muted && !hovered {
                colors.accent
            } else if hovered {
                colors.control.hover
            } else {
                // The panel's own ground, which is what a card's badge sits on when the thing it
                // switches is off — a hole in the row rather than a chip raised out of it. This
                // wore the raised surface instead, so the one control on an application's row
                // stood proud of every badge above it while saying the same kind of thing.
                colors.panel
            },
        ));
        scene.text.push(glyph_text(
            model::volume_glyph(value, muted),
            mute,
            mute.glyph_baseline(MUTE_GLYPH_SIZE),
            MUTE_GLYPH_SIZE,
            if muted && !hovered {
                colors.on_accent
            } else {
                colors.control.mark(hovered)
            },
        ));
    }
}

fn draw_row(
    scene: &mut OverlayScene,
    layout: Layout,
    index: usize,
    all: &[Control],
    paint: RowPaint,
) {
    let RowPaint {
        open,
        pointer_hover,
        keyboard_focus,
        colors,
        spin,
    } = paint;
    let highlighted = |target| pointer_hover == Some(target) || keyboard_focus == Some(target);
    let control = &all[index];
    let bounds = layout.row_for(all, index);
    // A heading is words on the panel and nothing else: no card, no badge, nothing to press.
    if matches!(
        control.kind,
        ControlKind::Heading | ControlKind::Scan { .. }
    ) {
        scene.text.push(text(
            &control.label,
            Rect::new(bounds.x, bounds.y, bounds.width, bounds.height),
            bounds.text_baseline(LABEL_SIZE),
            LABEL_SIZE,
            colors.text_muted,
            TextAlignment::Start,
        ));
        if let ControlKind::Scan { busy, .. } = control.kind {
            let action = wifi_scan_action(bounds);
            let hovered = highlighted(ControlTarget::Glyph(index));
            // A circle whatever it measures, because the radius is half its width — the shape a
            // notification card's controls take.
            //
            // Drawn at rest as well, on the panel's own ground, which is where every badge and
            // every mute in this panel stands. It used to appear only under the pointer or while
            // a scan ran, so the one control on that heading did not say it could be pressed
            // until the pointer was already on it — and a surface that arrives with the pointer
            // changes shape as it comes.
            //
            // The ground never moves except under the pointer. Running is something the control
            // is doing, not something being done to it, and a surface that changed tone while a
            // scan ran would be answering a press that a scan refuses — `target_at` and
            // `press_intent` both turn one away. What says "running" is the mark, below.
            scene.shapes.push(control::circle(
                action,
                if hovered {
                    colors.control.hover
                } else {
                    colors.panel
                },
            ));
            // Hover wins over running, because a running scan is pressed like any other: there
            // is nothing to promise that is not delivered. This used to read the other way, back
            // when `targets` withheld a busy scan and nothing could highlight one.
            // Pointed at, the hover tone's own foreground so the mark stays legible on it.
            // Running, the accent — the tone this panel lights everything that is doing
            // something in, and the one thing about this control that is meant to change while
            // it runs.
            let ink = if hovered {
                colors.control.mark(true)
            } else if busy {
                colors.accent
            } else {
                colors.control.mark(false)
            };
            if busy {
                // The scanning mark is a ring of discrete spokes, and the phase it is given is
                // stepped by that same count — see `motion::SPIN_SPOKES`. Turned by anything
                // finer, identical spokes caught between their own places read as the ring
                // vibrating rather than as anything going round.
                scene.rotated_icon_glyphs.push(OverlayRotatedIconGlyph::new(
                    OverlayIconGlyph {
                        content: "\u{f110}".to_owned(),
                        visual_bounds: action,
                        style: TextStyle::new(FontStack::SYMBOLS, control::GLYPH_SIZE, ink),
                    },
                    spin,
                ));
            } else {
                scene.text.push(glyph_text(
                    "\u{f0453}",
                    action,
                    action.glyph_baseline(control::GLYPH_SIZE),
                    control::GLYPH_SIZE,
                    ink,
                ));
            }
        }
        return;
    }
    // A card answers a press anywhere past its badge, so the whole card is what lights up —
    // fill and ink together, the way every hovered surface in the reference does it. Lighting
    // only part of the target it covers would be telling the user the press lands somewhere
    // smaller than it does.
    let card = card_state(control).is_some();
    let detail_slider = is_detail_slider(layout.tab, Some(control));
    let detail_switch = is_detail_switch(layout.tab, Some(control));
    let detail_empty =
        is_detail_tab(layout.tab) && matches!(control.kind, ControlKind::Empty { .. });
    // What the row's own marks center in, which is the whole row except where it grows with a
    // list underneath them.
    let band = layout.band(all, index);
    let body_hovered = card && highlighted(ControlTarget::Chevron(index));
    // A quick slider on Home sits plateless; on the Sound/Microphone detail tabs it sits in a
    // clean rounded card with a clickable mute circle on the left. Empty states inside detail
    // tabs stay plateless and centered instead of boxing an absence.
    let plateless_report = !card && matches!(control.kind, ControlKind::Info { .. });
    if (!is_quick(Some(control)) || detail_slider)
        && !plateless_report
        && !detail_empty
        && !matches!(control.kind, ControlKind::Devices { .. })
    {
        let plate = RoundedRect::new(
            bounds,
            CornerRadii::all(ROW_RADIUS),
            if body_hovered {
                colors.control.hover
            } else {
                colors.row
            },
        );
        scene.shapes.push(plate);
    }

    // A per-application level is a card of its own shape — a picture, two lines of words over a
    // track, and one control at the far end — and it is drawn whole here rather than threaded
    // through the badge-and-one-line path every other row shares. Nothing below this applies to
    // it: it heads no section, its leading slot is a picture rather than a badge, and its name
    // sits beside a subtitle instead of above a state.
    if let Some(app) = app_stream(Some(control)) {
        draw_app_level(scene, layout, index, all, app, paint);
        return;
    }

    if let Some(chevron) = layout.chevron(all, index) {
        let chevron_hovered = highlighted(ControlTarget::Chevron(index));
        scene.shapes.push(RoundedRect::new(
            chevron,
            CornerRadii::all(CHEVRON_SIZE * 0.5),
            if chevron_hovered {
                colors.control.hover
            } else {
                colors.track
            },
        ));
        scene.text.push(text(
            if open == control.section {
                "\u{f0143}"
            } else {
                "\u{f0140}"
            },
            chevron,
            chevron.glyph_baseline(VALUE_SIZE),
            VALUE_SIZE,
            if chevron_hovered {
                colors.control.hover_ink
            } else {
                colors.text
            },
            TextAlignment::Center,
        ));
    }

    let glyph_bounds = layout.glyph_for(all, index);
    let glyph_hovered = highlighted(ControlTarget::Glyph(index));
    // On a card the badge is the switch. It fills with the accent when the thing is on, sits on
    // the panel's own floor when it is off, and takes the hover tone under the pointer — three
    // fills for the three things a person can be told about a control they are about to press.
    //
    // Its hover is its own: the badge turns the thing on and the body opens its details, and a
    // badge that lit with the body would be promising the press it does not take.
    // Every badge answers the same question, and the wired card is no exception: the reference
    // paints a card's badge from its state alone — its accent while the thing is on, the floor
    // while it is off — and never from what pressing it would do. A muted endpoint is off, and a
    // live link is on.
    let lit = model::card_is_lit(control);
    let muted = matches!(control.kind, ControlKind::Slider { muted: true, .. });
    if detail_slider {
        scene.shapes.push(control::circle(
            glyph_bounds,
            if muted && !glyph_hovered {
                colors.accent
            } else if glyph_hovered {
                colors.control.hover
            } else {
                colors.panel
            },
        ));
        scene.text.push(glyph_text(
            control.glyph,
            glyph_bounds,
            glyph_bounds.glyph_baseline(MUTE_GLYPH_SIZE),
            MUTE_GLYPH_SIZE,
            if muted && !glyph_hovered {
                colors.on_accent
            } else {
                colors.control.mark(glyph_hovered)
            },
        ));
    } else if detail_switch {
        scene.text.push(glyph_text(
            control.glyph,
            glyph_bounds,
            glyph_bounds.glyph_baseline(BADGE_GLYPH_SIZE),
            BADGE_GLYPH_SIZE,
            if lit {
                colors.accent
            } else {
                colors.text_muted
            },
        ));
    } else {
        if glyph_hovered || card {
            scene.shapes.push(RoundedRect::new(
                glyph_bounds,
                CornerRadii::all(ROW_RADIUS),
                if glyph_hovered {
                    colors.control.hover
                } else if lit {
                    colors.accent
                } else {
                    // The panel's own floor, as the comment above promises and the reference draws:
                    // an off badge is a hole in the card, darker than it, never a raised chip.
                    colors.panel
                },
            ));
        }
        // An empty card carries no mark. The reference draws none either: a badge beside a sentence
        // saying nothing was found would be labelling an absence.
        if !matches!(
            control.kind,
            ControlKind::Empty { .. } | ControlKind::Devices { .. }
        ) {
            // An info report wears the reference's tone: the accent while the thing is working,
            // the muted ink while it is not — the glyph and the trailing word say it together.
            let info_tone = matches!(control.kind, ControlKind::Info { .. }).then(|| {
                if lit {
                    colors.accent
                } else {
                    colors.text_muted
                }
            });
            let glyph_color = if glyph_hovered || (card && lit) {
                // Every filled badge writes in the fill's own foreground — accent and hover fills
                // alike drown ordinary ink.
                colors.on_accent
            } else if muted && !is_quick(Some(control)) {
                // A mute the user pressed is a toggle that is on, which is how the reference draws
                // it — its mute buttons light with the accent while the stream is silenced. The
                // quick sliders' marks are decoration and merely dim: brightness borrows `muted`
                // for "no backlight", which is nothing anyone switched on.
                colors.accent
            } else if muted {
                colors.text_muted
            } else if let Some(tone) = info_tone.filter(|_| !card) {
                tone
            } else {
                colors.text
            };
            let bluetooth_scanning = control.id == ControlId::BluetoothScan
                && matches!(control.kind, ControlKind::Switch { on: true, .. });
            if bluetooth_scanning {
                // The same spoked mark the Wi-Fi scan turns: a discovering adapter's badge is the
                // busy scan glyph, so it takes the same stepped phase for the same reason. This is
                // the one other glyph in the panel that turns, and it turns the same way on purpose.
                scene.rotated_icon_glyphs.push(OverlayRotatedIconGlyph::new(
                    OverlayIconGlyph {
                        content: control.glyph.to_owned(),
                        visual_bounds: glyph_bounds,
                        style: TextStyle::new(FontStack::SYMBOLS, BADGE_GLYPH_SIZE, glyph_color),
                    },
                    spin,
                ));
            } else {
                scene.text.push(glyph_text(
                    control.glyph,
                    glyph_bounds,
                    glyph_bounds.glyph_baseline(BADGE_GLYPH_SIZE),
                    BADGE_GLYPH_SIZE,
                    glyph_color,
                ));
            }
        }
    }

    // A card stacks its name over its state; everything else keeps one centered line. The two
    // are the same text drawn at two heights, so a card that lost its subtitle would still read
    // as a labelled row rather than as a hole.
    let text_x = glyph_bounds.x + glyph_bounds.width + TRACK_INSET * 0.5;
    let right_limit = if detail_switch {
        layout.switch(all, index).x - TRACK_INSET * 0.5
    } else {
        bounds.x + bounds.width - TRACK_INSET
    };
    let text_width = (right_limit - text_x).max(0.0);
    // What every stack in this row centers in, and what one lone line centers in too.
    let band_bounds = Rect::new(text_x, bounds.y, text_width, band);
    if is_quick(Some(control)) || matches!(control.kind, ControlKind::Devices { .. }) {
        // Quick controls carry their meaning in the mark and track. Device lists are only their
        // entry cards: the section heading already names the list, and the reference adds no
        // parent card, glyph, or label around those entries.
    } else if let ControlKind::Switch { on, state } = &control.kind
        && detail_switch
    {
        let subtitle = (!state.is_empty()).then_some(state.as_str());
        let (title_baseline, state_baseline) = stacked_baselines(
            band_bounds,
            CARD_TITLE_SIZE,
            subtitle.map(|_| SUBTITLE_SIZE),
        );
        let mut title = text(
            &control.label,
            band_bounds,
            title_baseline,
            CARD_TITLE_SIZE,
            colors.text,
            TextAlignment::Start,
        );
        title.style = title
            .style
            .with_weight(crate::shared::ui::FontWeight::Semibold);
        scene.text.push(title);
        if let Some((state, baseline)) = subtitle.zip(state_baseline) {
            scene.text.push(text(
                state,
                band_bounds,
                baseline,
                SUBTITLE_SIZE,
                if *on {
                    colors.accent
                } else {
                    colors.text_muted
                },
                TextAlignment::Start,
            ));
        }
    } else if let ControlKind::Empty { detail } = &control.kind {
        // Its own stack, across the whole row: with no mark and no control there is nothing for
        // it to line up beside, and a sentence indented to a badge that is not there reads as a
        // row missing its icon. On detail tabs, empty list states stay plateless and centered
        // like the Notifications tab instead of boxing an absence.
        let column = Rect::new(
            bounds.x + TRACK_INSET,
            bounds.y,
            (bounds.width - TRACK_INSET * 2.0).max(0.0),
            band,
        );
        let (label_baseline, detail_baseline) =
            stacked_baselines(column, LABEL_SIZE, Some(VALUE_SIZE));
        if detail_empty {
            scene.text.push(text(
                &control.label,
                column,
                column.text_baseline(LABEL_SIZE),
                LABEL_SIZE,
                colors.text_muted,
                TextAlignment::Center,
            ));
        } else {
            scene.text.push(text(
                &control.label,
                column,
                label_baseline,
                LABEL_SIZE,
                colors.text,
                TextAlignment::Start,
            ));
            scene.text.push(text(
                detail,
                column,
                detail_baseline.unwrap_or(label_baseline),
                VALUE_SIZE,
                colors.text_muted,
                TextAlignment::Start,
            ));
        }
    } else if let Some(state) = card_state(control) {
        let (title_baseline, state_baseline) =
            stacked_baselines(band_bounds, CARD_TITLE_SIZE, Some(SUBTITLE_SIZE));
        let mut title = text(
            &control.label,
            band_bounds,
            title_baseline,
            CARD_TITLE_SIZE,
            if body_hovered {
                colors.on_accent
            } else {
                colors.text
            },
            TextAlignment::Start,
        );
        // The card's name carries the card; the reference weights it up for the same reason.
        title.style = title
            .style
            .with_weight(crate::shared::ui::FontWeight::Semibold);
        scene.text.push(title);
        scene.text.push(text(
            state,
            band_bounds,
            state_baseline.unwrap_or(title_baseline),
            SUBTITLE_SIZE,
            // The state reads in the accent when the thing is on, which is the same colour the
            // badge beside it is wearing — two marks, one fact. Under the pointer both of them
            // give way to the hover ink: on that fill, an accent subtitle is the one line that
            // would stop being legible.
            if body_hovered {
                colors.on_accent
            } else if lit {
                colors.accent
            } else {
                colors.text_muted
            },
            TextAlignment::Start,
        ));
    } else if let ControlKind::Info { detail, .. } = &control.kind {
        // A report's name and the reading under it are one block. Disconnected there is no
        // address to read, and the interface name is then the whole block: it centers alone
        // rather than holding the place the first of two lines had.
        let (name_baseline, detail_baseline) =
            stacked_baselines(band_bounds, LABEL_SIZE, detail.as_ref().map(|_| VALUE_SIZE));
        scene.text.push(text(
            &control.label,
            band_bounds,
            name_baseline,
            LABEL_SIZE,
            colors.text,
            TextAlignment::Start,
        ));
        if let Some((detail, baseline)) = detail.as_ref().zip(detail_baseline) {
            scene.text.push(text(
                detail,
                band_bounds,
                baseline,
                VALUE_SIZE,
                colors.text_muted,
                TextAlignment::Start,
            ));
        }
    } else if matches!(control.kind, ControlKind::Slider { .. }) {
        // A level's name sits above its own track rather than in the middle of the row: the
        // track already occupies the lower band, and a centered name would be drawn across it.
        scene.text.push(text(
            &control.label,
            band_bounds,
            bounds.y + band * 0.4,
            LABEL_SIZE,
            colors.text,
            TextAlignment::Start,
        ));
    } else {
        // One line and nothing under it, so it centers alone — level with the control the row
        // carries at its far end, which centers in the same band.
        scene.text.push(text(
            &control.label,
            band_bounds,
            band_bounds.text_baseline(LABEL_SIZE),
            LABEL_SIZE,
            colors.text,
            TextAlignment::Start,
        ));
    }

    match &control.kind {
        ControlKind::Slider { value, .. } => {
            let track = layout.track(all, index);
            scene.shapes.push(RoundedRect::new(
                track,
                CornerRadii::all(track.height * 0.5),
                colors.slider_track,
            ));
            let quick = is_quick(Some(control));
            // The fill stops under the handle rather than at the pointer, so the two meet at the
            // value instead of the fill running out from beneath a handle that is still moving.
            let filled = if quick {
                let handle = layout.handle(all, index, *value);
                handle.x + handle.width * 0.5 - track.x
            } else {
                track.width * f32::from(*value) / 100.0
            };
            if filled > 0.0 {
                scene.shapes.push(RoundedRect::new(
                    Rect::new(track.x, track.y, filled, track.height),
                    CornerRadii::all(track.height * 0.5),
                    if muted {
                        colors.text_muted
                    } else {
                        colors.accent
                    },
                ));
            }
            if quick {
                let handle = layout.handle(all, index, *value);
                // The same tones the plated levels wear, for the same reason.
                let knob_hovered = highlighted(ControlTarget::Track(index));
                let mut knob = RoundedRect::new(
                    handle,
                    CornerRadii::all(HANDLE_SIZE * 0.5),
                    knob_fill(colors, muted, knob_hovered),
                );
                // The accent ring is what ties the knob to the fill it rides on.
                if !muted {
                    knob.border = Some(Border {
                        width: 1.0,
                        color: colors.accent,
                    });
                }
                scene.shapes.push(knob);
            } else {
                scene.text.push(text(
                    &format!("{value}%"),
                    Rect::new(
                        bounds.x + bounds.width - TRACK_INSET - VALUE_WIDTH,
                        bounds.y,
                        VALUE_WIDTH,
                        ROW_HEIGHT,
                    ),
                    bounds.y + ROW_HEIGHT * 0.4,
                    VALUE_SIZE,
                    colors.text_muted,
                    TextAlignment::Center,
                ));
            }
        }
        ControlKind::Switch { on, .. } => {
            // A card says its state with the badge and the line under its name. A toggle beside
            // those would be a third mark for one fact, and the first thing to disagree with the
            // other two the moment any of them is wrong.
            if card_state(control).is_none() {
                let mut switch = ToggleSwitch::new(
                    layout.switch(all, index),
                    *on,
                    colors.accent,
                    colors.slider_track,
                    colors.on_accent,
                    colors.text_muted,
                )
                .hovered(
                    pointer_hover == Some(ControlTarget::Glyph(index)),
                    colors.control,
                );
                if keyboard_focus == Some(ControlTarget::Glyph(index)) {
                    switch.track.border = Some(Border {
                        width: 2.0,
                        color: colors.accent,
                    });
                }
                scene.shapes.push(switch.track);
                scene.shapes.push(switch.thumb);
            }
        }
        ControlKind::Devices { options } => {
            let viewport = layout.scroll_viewport(all);
            for (option, device) in options.iter().enumerate() {
                let entry = layout.device(all, index, option);
                // Only a card wholly past an edge is skipped. One the edge crosses is drawn
                // entire and cut per pixel by the caller's clip, the way a scroll view shows
                // that its list continues below.
                if entry.y >= viewport.y + viewport.height || entry.y + entry.height <= viewport.y {
                    continue;
                }
                let action = layout.device_action(all, index, option);
                let remove_action = layout.remove(all, index, option);
                let action_hovered =
                    highlighted(ControlTarget::Option { row: index, option }) && action.is_some();
                let remove_hovered = highlighted(ControlTarget::Remove { row: index, option });
                let entry_hovered = matches!(
                    pointer_hover,
                    Some(
                        ControlTarget::Entry {
                            row,
                            option: hovered_option
                        } | ControlTarget::Option {
                            row,
                            option: hovered_option
                        } | ControlTarget::Remove {
                            row,
                            option: hovered_option
                        }
                    ) if row == index && hovered_option == option
                );
                // The entry never fills on hover, but its hairline follows the pointer across the
                // whole card. Action pills retain their stronger fill and remain the only targets
                // that accept a press.
                let mut entry_card =
                    RoundedRect::new(entry, CornerRadii::all(ROW_RADIUS), colors.row);
                if entry_hovered {
                    entry_card.border = Some(Border {
                        width: 1.0,
                        color: colors.control.hover,
                    });
                }
                scene.shapes.push(entry_card);
                // The trailing word, toned by whether it is an offer at all: anything the row
                // will act on wears the accent, and what is merely already true — the endpoint
                // in use, an attempt still out — stays quiet. The word itself says which way the
                // press goes, so "Disconnect" needs no second tone to say it again.
                let word = action_word(device);
                let rest_ink = match (device.action, device.is_default) {
                    (RowAction::Pick, true) | (RowAction::Busy, _) => colors.text_muted,
                    _ => colors.accent,
                };
                let (fill, word_color) =
                    colors.control.paint(action_hovered, colors.panel, rest_ink);
                if let Some(action) = action {
                    scene.shapes.push(pill::capsule(action, fill));
                }
                if let Some(word_area) = layout.device_word(all, index, option) {
                    // Laid out to the padded box rather than to the pill, so the padding survives a
                    // word wider than the room left for it: constrained to the whole pill, a word
                    // cut short ends on the pill's own edge.
                    let label_box = ACTION_PILL.label_box(word_area);
                    scene.text.push(text(
                        word,
                        label_box,
                        word_area.text_baseline(VALUE_SIZE),
                        VALUE_SIZE,
                        word_color,
                        TextAlignment::Center,
                    ));
                }
                if let Some(remove) = remove_action {
                    // A word, as the reference offers it — "Forget" — on the same pill its
                    // neighbour wears. It used to surface only under the pointer, which put two
                    // controls on one entry answering a press two different ways: the row's own
                    // action always visibly, and this one only once somebody had found it. A
                    // surface that arrives with the pointer does not say a thing can be pressed
                    // until the pointer is already on it.
                    let (fill, ink) =
                        colors
                            .control
                            .paint(remove_hovered, colors.panel, colors.accent);
                    scene.shapes.push(pill::capsule(remove, fill));
                    scene.text.push(text(
                        REMOVE_LABEL,
                        ACTION_PILL.label_box(remove),
                        remove.text_baseline(VALUE_SIZE),
                        VALUE_SIZE,
                        ink,
                        TextAlignment::Center,
                    ));
                }
                // One rule for a row's leading picture, whatever the list: a network's signal
                // arc, a device's own kind, an audio endpoint's speaker. The entry says which
                // by carrying its own mark.
                let icon_width = if device.glyph.is_some() {
                    QUICK_ICON_WIDTH + TRACK_INSET
                } else {
                    0.0
                };
                if let Some(entry_glyph) = device.glyph {
                    let icon_bounds = Rect::new(
                        entry.x + TRACK_INSET,
                        entry.y + (entry.height - QUICK_ICON_WIDTH) * 0.5,
                        QUICK_ICON_WIDTH,
                        QUICK_ICON_WIDTH,
                    );
                    scene.text.push(glyph_text(
                        entry_glyph,
                        icon_bounds,
                        icon_bounds.glyph_baseline(AUDIO_DEVICE_GLYPH_SIZE),
                        AUDIO_DEVICE_GLYPH_SIZE,
                        if device.is_default {
                            colors.accent
                        } else {
                            colors.text
                        },
                    ));
                }
                // The label gives up its own room to the control rather than running under
                // it, so a long device name is cut short instead of drawn over. Measured to
                // where the trailing pill actually starts rather than to a width assumed for
                // it: the pills are as wide as their own words now, so a fixed reservation
                // would either overlap the name or leave a gap beside it.
                let label_x = entry.x + TRACK_INSET + icon_width;
                let label_right = layout
                    .device_word(all, index, option)
                    .map_or(entry.x + entry.width, |word| word.x)
                    - TRACK_INSET;
                let label_area = Rect::new(
                    label_x,
                    entry.y,
                    (label_right - label_x).max(0.0),
                    DEVICE_HEIGHT,
                );
                // Two lines when the row has a state to report, one centered line when the name
                // is the whole story — the same 48px card either way, as the reference sizes it.
                // Either way the block centers: an entry that only knows its own name must not
                // leave that name where the first of two lines was.
                let (name_baseline, meta_baseline) = stacked_baselines(
                    label_area,
                    VALUE_SIZE,
                    device.meta.as_ref().map(|_| META_SIZE),
                );
                let mut name = text(
                    &device.description,
                    label_area,
                    name_baseline,
                    VALUE_SIZE,
                    if device.is_default {
                        colors.accent
                    } else {
                        colors.text
                    },
                    TextAlignment::Start,
                );
                name.style = name
                    .style
                    .with_weight(crate::shared::ui::FontWeight::Semibold);
                scene.text.push(name);
                if let Some((meta, meta_baseline)) = device.meta.as_ref().zip(meta_baseline) {
                    let meta_color = if device.is_default {
                        colors.accent
                    } else {
                        colors.text_muted
                    };
                    // The lock leads the meta line: secured is a fact about the network, and
                    // the reference says it with this mark rather than with a word — its
                    // absence is what "open" looks like.
                    let lock_width = if device.locked {
                        let lock_bounds =
                            Rect::new(label_area.x, label_area.y, LOCK_SLOT, label_area.height);
                        scene.text.push(glyph_text(
                            GLYPH_LOCK,
                            lock_bounds,
                            meta_baseline,
                            META_SIZE,
                            meta_color,
                        ));
                        LOCK_SLOT
                    } else {
                        0.0
                    };
                    scene.text.push(text(
                        meta,
                        Rect::new(
                            label_area.x + lock_width,
                            label_area.y,
                            (label_area.width - lock_width).max(0.0),
                            label_area.height,
                        ),
                        meta_baseline,
                        META_SIZE,
                        meta_color,
                        TextAlignment::Start,
                    ));
                }
            }
        }
        // Everything an empty card draws is its own stack above; there is no control beside it.
        ControlKind::Empty { .. } => {}
        // A heading already returned before any of this: it draws its words and nothing else.
        ControlKind::Heading | ControlKind::Scan { .. } => {}
        // A compact report is drawn as a card, and a card already says its one fact under its
        // own name. Drawing it again here put the state twice on the same row — once beside the
        // title and once under it, overlapping — which is what an Ethernet card reading
        // "Ethernet Connected / Connected" was.
        ControlKind::Info { .. } if card_state(control).is_some() => {}
        // The name and the address under it are drawn with the rest of the row's words, so the
        // two center as one block; only the trailing state is left to this arm.
        ControlKind::Info { state, healthy, .. } => {
            // The report has no plate of its own, so [`REPORT_INSET`] is what holds its contents
            // off the row's edges — the same distance at both ends, so the mark and the state
            // word sit symmetrically rather than one hugging the panel while the other does not.
            let state_area = Rect::new(
                bounds.x + bounds.width - REPORT_INSET - STATE_WIDTH,
                bounds.y,
                STATE_WIDTH,
                band,
            );
            scene.text.push(text(
                state,
                state_area,
                state_area.text_baseline(VALUE_SIZE),
                VALUE_SIZE,
                if *healthy {
                    colors.accent
                } else {
                    colors.text_muted
                },
                TextAlignment::End,
            ));
        }
        // A question is a modal now, drawn on its own scrim by `super::prompt`. Nothing puts
        // one among the rows, and a row here would be a control behind its own backdrop.
        ControlKind::Prompt { .. } => {}
    }
}

/// One symbol glyph, clipped and never ellipsized: the wide three-wave speaker must overflow
/// its narrow box by a pixel of air, not turn into the three dots that mean cut text.
fn glyph_text(content: &str, within: Rect, baseline: f32, size: f32, color: Color) -> OverlayText {
    let mut run = text(
        content,
        within,
        baseline,
        size,
        color,
        TextAlignment::Center,
    );
    if let Some(constraint) = run.constraint.as_mut() {
        constraint.overflow = TextOverflow::Clip;
    }
    run
}

fn text(
    content: &str,
    within: Rect,
    baseline: f32,
    size: f32,
    color: Color,
    alignment: TextAlignment,
) -> OverlayText {
    OverlayText {
        content: content.to_owned(),
        baseline: (within.x, baseline),
        style: TextStyle::new(FontStack::UI, size, color),
        constraint: Some(TextConstraint {
            maximum_width: within.width,
            maximum_lines: 1,
            alignment,
            overflow: TextOverflow::EndEllipsis,
        }),
        tints: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLORS: Colors = Colors::resolve(&Theme::DEFAULT.palette);

    #[test]
    fn media_hover_uses_the_shared_fill_and_ink_without_an_outline() {
        let state = NowPlaying::sample();
        let rows = [wifi_control(vec![])];
        let layout =
            Layout::anchored(1920, 1080, 960.0, &rows, 0).with_media(&rows, 1080, 0, Some(&state));
        for button in MediaButton::ALL {
            if button == MediaButton::Seek {
                continue;
            }
            let bounds = layout.media_button(button);
            let scene = compose_in(
                View {
                    pointer_hover: Some(ControlTarget::Media(button)),
                    ..view(&rows)
                },
                Language::En,
                Some(MediaView {
                    state: &state,
                    elapsed: Some(30.0),
                }),
            );
            let shape = scene.shapes.iter().find(|s| s.bounds == bounds).unwrap();
            assert_eq!(shape.border, None, "{button:?}");
            assert_eq!(shape.fill, COLORS.control.hover, "{button:?}");
            let ink = if button == MediaButton::Player {
                scene
                    .text
                    .iter()
                    .find(|t| t.content == state.source)
                    .unwrap()
                    .style
                    .color
            } else {
                scene
                    .icon_glyphs
                    .iter()
                    .find(|g| g.visual_bounds == bounds)
                    .unwrap()
                    .style
                    .color
            };
            assert_eq!(ink, COLORS.control.hover_ink, "{button:?}");
        }
    }

    #[test]
    fn media_hour_labels_leave_room_for_the_same_seek_target_while_dragging() {
        let rows = [wifi_control(vec![])];
        let mut state = NowPlaying::sample();
        let plain = Layout::anchored(1920, 1080, 960.0, &rows, 0);
        let short = plain.with_media(&rows, 1080, 0, Some(&state));
        assert_eq!(short.media_button(MediaButton::Seek).width, 206.0);
        state.length = 36_001.0;
        let layout = plain.with_media(&rows, 1080, 0, Some(&state));
        let track = layout.media_button(MediaButton::Seek);
        assert_eq!(layout.media_fraction(track.x + track.width / 2.0), 0.5);
        for (elapsed, expected) in [(3599.0, "59:59"), (9285.0, "2:34:45")] {
            let scene = compose_in(
                view(&rows),
                Language::En,
                Some(MediaView {
                    state: &state,
                    elapsed: Some(elapsed),
                }),
            );
            let current = scene.text.iter().find(|t| t.content == expected).unwrap();
            let total = scene.text.iter().find(|t| t.content == "10:00:01").unwrap();
            assert!(
                current.baseline.0 + current.constraint.as_ref().unwrap().maximum_width < track.x
            );
            assert!(track.x + track.width < total.baseline.0);
            assert!(
                scene
                    .shapes
                    .iter()
                    .any(|s| s.bounds.x == track.x && s.bounds.width == track.width)
            );
        }
    }

    #[test]
    fn media_matches_profile_and_moves_paint_and_hits_together() {
        let rows = [wifi_control(vec![])];
        let mut state = NowPlaying::sample();
        let plain = Layout::anchored(1920, 1080, 960.0, &rows, 0);
        let layout = plain.with_media(&rows, 1080, 0, Some(&state));
        let profile = layout.header_card();
        let card = layout.media_card();
        assert_eq!(profile, plain.header_card());
        assert_eq!(
            (card.x, card.width, card.height),
            (profile.x, profile.width, profile.height)
        );
        assert_eq!(card.y, profile.y + profile.height + ROW_GAP);
        assert_eq!(layout.row_for(&rows, 0).y, card.y + card.height + ROW_GAP);
        assert_eq!(plain.row_for(&rows, 0).y, card.y);
        let scene = compose_in(
            view(&rows),
            Language::En,
            Some(MediaView {
                state: &state,
                elapsed: Some(30.0),
            }),
        );
        assert!(scene.shapes.iter().any(|s| s.bounds == card));
        assert!(scene.text.iter().any(|t| t.content == "0:30"));
        for button in MediaButton::ALL {
            let target = ControlTarget::Media(button);
            let bounds = layout.media_button(button);
            let (x, y) = (
                bounds.x + bounds.width * 0.5,
                bounds.y + bounds.height * 0.5,
            );
            assert!(layout.targets(&rows).contains(&target));
            assert_eq!(layout.target_at(x, y, &rows), Some(target));
        }
        state.controls.enabled = 0;
        let disabled = plain.with_media(&rows, 1080, 0, Some(&state));
        let bar = disabled.media_button(MediaButton::Seek);
        assert_eq!(disabled.target_at(bar.x + 1.0, bar.y + 1.0, &rows), None);
        assert_eq!(disabled.media_fraction(bar.x - 1.0), 0.0);
        assert_eq!(disabled.media_fraction(bar.x + bar.width + 1.0), 1.0);
        assert_eq!(disabled.targets(&rows), plain.targets(&rows));
    }

    #[test]
    fn media_empty_controls_keeps_fixed_height_and_short_screen_scroll_stays_consistent() {
        let state = NowPlaying::sample();
        let plain_empty = Layout::anchored(1920, 1080, 960.0, &[], 0);
        let empty = plain_empty.with_media(&[], 1080, 0, Some(&state));
        assert_eq!(plain_empty.panel.height, PANEL_HEIGHT);
        assert_eq!(empty.panel.height, PANEL_HEIGHT);

        // 6 full-width rows (354px) fit inside the fixed 520px panel without media, but must
        // scroll once the media card claims an extra header row above the body.
        let rows: Vec<Control> = (0..6).map(|_| quick_row(50)).collect();
        let plain = Layout::anchored(1280, 720, 640.0, &rows, 0);
        assert_eq!(plain.panel.height, PANEL_HEIGHT);
        assert_eq!(plain.max_scroll_for(&rows), 0);
        let top = plain.with_media(&rows, 720, 0, Some(&state));
        assert_eq!(top.panel.height, PANEL_HEIGHT);
        let max_scroll = top.max_scroll_for(&rows);
        assert!(max_scroll > 0);
        let bottom = Layout::anchored(1280, 720, 640.0, &rows, max_scroll).with_media(
            &rows,
            720,
            max_scroll,
            Some(&state),
        );
        assert_eq!(bottom.scroll, max_scroll);
        assert!(
            bottom.is_visible(&rows, rows.len() - 1),
            "last row must remain visible at max scroll"
        );
        assert!(
            !bottom.is_visible(&rows, 0),
            "scrolled-past row must not draw over the media card"
        );
        let viewport = bottom.scroll_viewport(&rows);
        let last = bottom.row_for(&rows, rows.len() - 1);
        assert!(last.y >= viewport.y);
        assert!(last.y + last.height <= viewport.y + viewport.height + 0.01);
    }

    /// The panel hangs under the bar that opened it, whatever that bar measures.
    ///
    /// This process used to hold the bar's height as a number of its own — forty-two, written
    /// down here and true of one configuration. A bar whose height a file decides makes a copy of
    /// it wrong the first time somebody changes a margin, and wrong in the way nobody reports: a
    /// taller bar and the panel opens inside it.
    #[test]
    fn the_panel_hangs_under_whatever_bar_opened_it() {
        let controls = [wifi_control(Vec::new())];

        let mut seen = Vec::new();
        for bar_bottom in [42.0, 54.0, 70.0, 96.0] {
            let layout = Layout::anchored_open(1920, 1080, 960.0, bar_bottom, &controls, 0, None);
            assert_eq!(
                layout.panel.y,
                bar_bottom + PANEL_GAP,
                "a bar ending at {bar_bottom} puts the panel just under it"
            );
            assert!(
                layout.panel.y >= bar_bottom,
                "and never inside it: {} is above {bar_bottom}",
                layout.panel.y
            );
            seen.push(layout.panel.y);
        }
        seen.dedup();
        assert_eq!(seen.len(), 4, "every bar gets its own placement");
    }

    /// A screen too short for the panel under the bar pulls it back on.
    ///
    /// The clamp is the same one the horizontal anchor keeps: a panel that hangs off the bottom
    /// has controls nobody can reach by any means at all.
    #[test]
    fn a_screen_too_short_pulls_the_panel_back_onto_it() {
        let controls = [wifi_control(Vec::new())];
        let layout = Layout::anchored_open(1920, 200, 960.0, 900.0, &controls, 0, None);

        assert!(layout.panel.y >= EDGE_MARGIN, "on the screen");
        assert!(
            layout.panel.y + layout.panel.height <= 200.0 - EDGE_MARGIN + 0.001,
            "and wholly on it: {:?}",
            layout.panel
        );
    }

    /// The panel as it opens: nothing hovered, no list unfolded, no picture set.
    fn view<'a>(controls: &'a [Control]) -> View<'a> {
        View {
            bar_bottom: BAR_BOTTOM_FALLBACK,
            prompt: None,
            controls,
            open: None,
            pointer_hover: None,
            keyboard_focus: None,
            spin: 0.0,
            avatar: None,
            name: None,
            uptime: None,
            theme: &Theme::DEFAULT,
            scroll: 0,
            width: 1920,
            height: 1080,
            anchor_x: 960.0,
        }
    }
    use crate::features::controlcenter::model::{
        ControlId, DeviceOption, RowAction, heading_control,
    };
    use crate::platform::audio::{AudioState, Endpoint};
    use crate::platform::network_devices::Adapter;
    use crate::platform::system_services::{BluetoothState, PowerProfile, SystemServices};

    /// Whether an open section drew this word, confined by its viewport.
    ///
    /// Detail words never reach the unclipped layer: the whole point of the confinement is that
    /// they travel with the rect that cuts them, exactly as the shapes under them do.
    fn confined(scene: &OverlayScene, viewport: Rect, content: &str, baseline: f32) -> bool {
        scene.confined_text.iter().any(|(clip, item)| {
            *clip == viewport && item.content == content && item.baseline.1 == baseline
        })
    }

    /// Whether the panel drew this word at all, in either layer: an open section's words travel
    /// confined by its viewport, everything else travels whole.
    fn drew(scene: &OverlayScene, content: &str) -> bool {
        scene.text.iter().any(|item| item.content == content)
            || scene
                .confined_text
                .iter()
                .any(|(_, item)| item.content == content)
    }

    /// The two baselines a device entry's name and meta line take.
    ///
    /// Asked of the one rule that places them rather than spelled out here: a literal in a test
    /// is a second copy of the arithmetic, and it agrees with the drawing only until either moves.
    fn entry_baselines(entry: Rect) -> (f32, f32) {
        let (name, meta) = stacked_baselines(
            Rect::new(entry.x, entry.y, entry.width, DEVICE_HEIGHT),
            VALUE_SIZE,
            Some(META_SIZE),
        );
        (name, meta.expect("an entry with a meta line has two"))
    }

    /// Whether a shape of these bounds was drawn, confined by the viewport.
    fn confined_shape(scene: &OverlayScene, viewport: Rect, bounds: Rect) -> bool {
        scene.shapes.iter().any(|shape| {
            shape.bounds == bounds && shape.clip.is_some_and(|clip| clip.bounds == viewport)
        })
    }

    /// The center of one target's own rectangle, which is where a press aimed at it would land.
    fn center_of(layout: Layout, controls: &[Control], target: ControlTarget) -> Option<Rect> {
        Some(match target {
            ControlTarget::Sidebar(tab) => layout.sidebar_button(tab),
            ControlTarget::TabToggle => layout.header_toggle(),
            ControlTarget::Settings => layout.settings_button(),
            ControlTarget::Media(button) => layout.media_button(button),
            ControlTarget::Notification(_) => return None,
            ControlTarget::Chevron(index) => layout.chevron(controls, index)?,
            ControlTarget::Track(index) => layout.track(controls, index),
            ControlTarget::Glyph(index) => match controls[index].kind {
                ControlKind::Switch { .. } if card_state(&controls[index]).is_none() => {
                    layout.switch(controls, index)
                }
                ControlKind::Scan { .. } => wifi_scan_action(layout.row_for(controls, index)),
                _ => layout.glyph_for(controls, index),
            },
            ControlTarget::Mute(index) => layout.mute(controls, index)?,
            ControlTarget::Entry { row, option } => layout.device(controls, row, option),
            ControlTarget::Remove { row, option } => layout.remove(controls, row, option)?,
            ControlTarget::Option { row, option } => match &controls[row].kind {
                ControlKind::Devices { .. } => layout.device_action(controls, row, option)?,
                _ => return None,
            },
        })
    }

    /// One application's own level, the panel's only two-line control.
    fn app_row(name: &str, value: u8, muted: bool, app: model::AppStream) -> Control {
        Control {
            id: ControlId::Stream(7),
            section: None,
            glyph: "\u{f0386}",
            label: name.into(),
            kind: ControlKind::Slider {
                value,
                muted,
                app: Some(app),
            },
        }
    }

    /// The quick level the mixer's sliders have to look like.
    fn quick_row(value: u8) -> Control {
        Control {
            id: ControlId::OutputLevel,
            section: None,
            glyph: "\u{f028}",
            label: "Output volume".into(),
            kind: ControlKind::Slider {
                value,
                muted: false,
                app: None,
            },
        }
    }

    fn wifi_control(options: Vec<DeviceOption>) -> Control {
        Control {
            id: ControlId::WifiNetworks,
            section: None,
            glyph: "wifi",
            label: "Networks".into(),
            kind: ControlKind::Devices { options },
        }
    }

    fn wifi_option(name: &str) -> DeviceOption {
        DeviceOption {
            name: name.into(),
            description: name.into(),
            is_default: false,
            removable: false,
            meta: Some("Available".into()),
            action: RowAction::Link { pair: false },
            glyph: None,
            locked: false,
        }
    }

    /// The panel exactly as the report's screenshot had it: quick sliders, the five cards, and
    /// the Ethernet section open on an info row plus several saved profiles.
    fn ethernet_open_controls() -> Vec<Control> {
        let card = |id, label: &str, state: &str, healthy| Control {
            id,
            section: None,
            glyph: "x",
            label: label.into(),
            kind: ControlKind::Info {
                detail: None,
                state: state.into(),
                healthy,
            },
        };
        vec![
            Control {
                id: ControlId::OutputVolume,
                section: None,
                glyph: "v",
                label: "Volume".into(),
                kind: ControlKind::Slider {
                    value: 40,
                    muted: false,
                    app: None,
                },
            },
            Control {
                id: ControlId::Brightness,
                section: None,
                glyph: "b",
                label: "Brightness".into(),
                kind: ControlKind::Slider {
                    value: 20,
                    muted: false,
                    app: None,
                },
            },
            card(ControlId::Ethernet, "enp6s0", "Connected", true),
            Control {
                id: ControlId::Wireless,
                section: None,
                glyph: "w",
                label: "Wi-Fi".into(),
                kind: ControlKind::Switch {
                    on: false,
                    state: "Wi-Fi is off".into(),
                },
            },
            card(ControlId::Output, "Output", "40%", true),
            card(ControlId::Input, "Input", "90%", true),
            Control {
                id: ControlId::Bluetooth,
                section: None,
                glyph: "t",
                label: "Bluetooth".into(),
                kind: ControlKind::Switch {
                    on: false,
                    state: "Off".into(),
                },
            },
            heading_control("Ethernet info"),
            Control {
                id: ControlId::Adapter(Adapter::Wired),
                section: None,
                glyph: "e",
                label: "enp6s0".into(),
                kind: ControlKind::Info {
                    detail: Some("192.168.1.12".into()),
                    state: "Connected".into(),
                    healthy: true,
                },
            },
            heading_control("Connection profiles"),
            Control {
                id: ControlId::WiredProfiles,
                section: None,
                glyph: "p",
                label: "Wired profile".into(),
                kind: ControlKind::Devices {
                    options: (1..=5)
                        .map(|profile| DeviceOption {
                            name: format!("/profile/{profile}"),
                            description: format!("Wired connection {profile}"),
                            is_default: profile == 1,
                            removable: false,
                            meta: Some(if profile == 1 { "Active" } else { "Available" }.into()),
                            action: RowAction::Switch,
                            glyph: None,
                            locked: false,
                        })
                        .collect(),
                },
            },
        ]
    }

    #[test]
    fn open_ethernet_draws_profiles_that_intersect_the_viewport() {
        let controls = ethernet_open_controls();
        let mut opened = view(&controls);
        opened.height = 648;
        opened.open = Some(Section::Ethernet);

        let scene = compose(opened);

        assert!(drew(&scene, "Wired connection 1"));
    }

    #[test]
    fn scrolling_open_ethernet_reaches_the_last_saved_profile() {
        let controls = ethernet_open_controls();
        let open = Some(Section::Ethernet);
        let layout =
            Layout::anchored_open(422, 648, 211.0, BAR_BOTTOM_FALLBACK, &controls, 0, open);
        let max_scroll = layout.max_scroll_for(&controls);
        assert!(max_scroll > 0);
        let mut scrolled = view(&controls);
        scrolled.width = 422;
        scrolled.height = 648;
        scrolled.open = open;
        scrolled.scroll = max_scroll;

        let scene = compose(scrolled);

        assert!(drew(&scene, "Wired connection 5"));
    }

    #[test]
    fn maximum_detail_scroll_keeps_the_last_profile_border_inside_the_viewport() {
        let controls = ethernet_open_controls();
        let open = Some(Section::Ethernet);
        let initial =
            Layout::anchored_open(422, 648, 211.0, BAR_BOTTOM_FALLBACK, &controls, 0, open);
        let scroll = initial.max_scroll_for(&controls);
        let layout = Layout::anchored_open(
            422,
            648,
            211.0,
            BAR_BOTTOM_FALLBACK,
            &controls,
            scroll,
            open,
        );
        let viewport = layout
            .detail_viewport(&controls)
            .expect("ethernet detail viewport");
        let row = controls.len() - 1;
        let option = 4;
        let card = layout.device(&controls, row, option);

        assert!(card.y >= viewport.y);
        assert!(card.y + card.height <= viewport.y + viewport.height);

        let mut scrolled = view(&controls);
        scrolled.width = 422;
        scrolled.height = 648;
        scrolled.anchor_x = 211.0;
        scrolled.open = open;
        scrolled.scroll = scroll;
        scrolled.pointer_hover = Some(ControlTarget::Entry { row, option });
        let scene = compose(scrolled);
        let border = scene
            .shapes
            .iter()
            .find(|shape| shape.bounds == card)
            .expect("last profile card is drawn");

        assert_eq!(border.clip.map(|clip| clip.bounds), Some(viewport));
        assert_eq!(
            border.border,
            Some(Border {
                width: 1.0,
                color: COLORS.control.hover,
            })
        );
    }

    /// A section whose rows carry pictures, which is the layer the sweep below used to miss.
    fn output_open_controls() -> Vec<Control> {
        // Only one section's detail is ever in the list — `sectioned` removes the rest — so the
        // wired rows come out before the application ones go in, or these would be laid out after
        // them and fall outside the viewport entirely.
        let mut controls: Vec<Control> = ethernet_open_controls()
            .into_iter()
            .filter(|control| !model::is_section_detail(control.id, Section::Ethernet))
            .collect();
        controls.push(Control {
            id: ControlId::Heading("Application Volumes"),
            section: None,
            glyph: "a",
            label: "Application Volumes".into(),
            kind: ControlKind::Heading,
        });
        // Enough of them that the last ones fall past the fold at every height swept below.
        for id in 0..12 {
            controls.push(Control {
                id: ControlId::Stream(id),
                section: None,
                glyph: "s",
                label: format!("Firefox {id}"),
                kind: ControlKind::Slider {
                    value: 80,
                    muted: false,
                    app: Some(model::AppStream {
                        subtitle: Some("Play Chess Online".into()),
                        icon: Some(model::AppIcon {
                            desktop_entry: "firefox.desktop".into(),
                            icon_name: "firefox".into(),
                        }),
                    }),
                },
            });
        }
        controls
    }

    #[test]
    fn an_open_section_never_draws_past_the_panels_own_bottom() {
        let controls = output_open_controls();
        for height in [1080, 800, 600, 535] {
            let layout = Layout::anchored_open(
                1920,
                height,
                960.0,
                BAR_BOTTOM_FALLBACK,
                &controls,
                0,
                Some(Section::Output),
            );
            let bottom = layout.panel.y + layout.panel.height;
            let mut opened = view(&controls);
            opened.open = Some(Section::Output);
            opened.height = height;
            let scene = compose(opened);
            for text in &scene.text {
                assert!(
                    text.baseline.1 <= bottom + 0.5,
                    "at height {height}: text {:?} has baseline {} past panel bottom {bottom}",
                    text.content,
                    text.baseline.1,
                );
            }
            // A confined word may sit past the edge; the rect that cuts it may not.
            for (clip, text) in &scene.confined_text {
                assert!(
                    clip.y + clip.height <= bottom + 0.5,
                    "at height {height}: text {:?} is confined by a rect past panel bottom {bottom}",
                    text.content,
                );
            }
            for glyph in &scene.clipped_icon_glyphs {
                let (clip, _) = glyph;
                assert!(
                    clip.y + clip.height <= bottom + 0.5,
                    "at height {height}: a glyph is confined by a rect past panel bottom {bottom}",
                );
            }
            for shape in &scene.shapes {
                let shape_bottom = shape.bounds.y + shape.bounds.height;
                let clipped = shape
                    .clip
                    .is_some_and(|clip| clip.bounds.y + clip.bounds.height <= bottom + 0.5);
                assert!(
                    shape_bottom <= bottom + 0.5 || clipped,
                    "at height {height}: a shape reaches {shape_bottom} past panel bottom {bottom} without a clip",
                );
            }
            // The one layer this sweep used to skip. A row's picture is not text and not a glyph,
            // and left unconfined it was drawn whole wherever its bounds landed — an application's
            // logo on the desktop below, under a card the fold had already cut.
            for icon in &scene.icons {
                let icon_bottom = icon.bounds.y + icon.bounds.height;
                let clipped = icon
                    .clip
                    .is_some_and(|clip| clip.y + clip.height <= bottom + 0.5);
                assert!(
                    icon_bottom <= bottom + 0.5 || clipped,
                    "at height {height}: a picture reaches {icon_bottom} past panel bottom {bottom} without a clip",
                );
            }
        }
    }

    #[test]
    fn inactive_control_center_keeps_fixed_height_and_clamps_to_short_displays() {
        let layout = Layout::anchored_open(1920, 1080, 960.0, BAR_BOTTOM_FALLBACK, &[], 0, None);
        assert_eq!(layout.panel.height, PANEL_HEIGHT);

        let short = Layout::anchored_open(1920, 360, 960.0, BAR_BOTTOM_FALLBACK, &[], 0, None);
        assert_eq!(short.panel.height, 344.0);
    }

    #[test]
    fn an_open_section_takes_the_height_the_display_allows() {
        let controls = [wifi_control(
            (0..10)
                .map(|i| wifi_option(&format!("Network {i}")))
                .collect(),
        )];
        let layout = Layout::anchored_open(
            1920,
            1080,
            960.0,
            BAR_BOTTOM_FALLBACK,
            &controls,
            0,
            Some(Section::Wifi),
        );
        assert_eq!(layout.panel.height, PANEL_HEIGHT);

        // A short display no longer halves the panel: it grants everything above its own
        // margins, so a section that fits the screen is never pushed below the fold.
        let short = Layout::anchored_open(
            1920,
            600,
            960.0,
            BAR_BOTTOM_FALLBACK,
            &controls,
            0,
            Some(Section::Wifi),
        );
        assert!(short.panel.height <= 600.0 - 16.0);
        assert!(short.panel.height > 420.0);
        assert!(short.panel.y + short.panel.height <= 600.0 - EDGE_MARGIN);
    }

    #[test]
    fn scrolling_keeps_detail_sections_in_one_coordinate_space() {
        let controls = [wifi_control(
            (0..10)
                .map(|i| wifi_option(&format!("Network {i}")))
                .collect(),
        )];
        let open = Some(Section::Wifi);
        let zero = Layout::anchored_open(648, 648, 324.0, BAR_BOTTOM_FALLBACK, &controls, 0, open);
        let max = zero.max_scroll_for(&controls);
        assert!(max > 0);

        for scroll in [0, max] {
            let layout = Layout::anchored_open(
                648,
                648,
                324.0,
                BAR_BOTTOM_FALLBACK,
                &controls,
                scroll,
                open,
            );
            let row = layout.row_for(&controls, 0);
            for option in 0..10 {
                let entry = layout.device(&controls, 0, option);
                let expected = row.y + DEVICE_GAP + option as f32 * (DEVICE_HEIGHT + ROW_GAP);
                assert!((entry.y - expected).abs() < f32::EPSILON);
            }
        }
    }

    #[test]
    fn long_wifi_list_draws_before_scrolling_and_reaches_its_last_entry() {
        let controls = [wifi_control(
            (0..10)
                .map(|i| wifi_option(&format!("Network {i}")))
                .collect(),
        )];
        let mut initial = view(&controls);
        initial.open = Some(Section::Wifi);
        let first = compose(initial);
        assert!(drew(&first, "Network 0"));
        assert!(
            first
                .confined_text
                .iter()
                .any(|(_, text)| text.content.starts_with("Network "))
        );
        let first_layout = Layout::anchored_open(
            1920,
            1080,
            960.0,
            BAR_BOTTOM_FALLBACK,
            &controls,
            0,
            Some(Section::Wifi),
        );
        assert_eq!(
            first_layout.device(&controls, 0, 1).y - first_layout.device(&controls, 0, 0).y,
            DEVICE_HEIGHT + ROW_GAP
        );
        let max_scroll = Layout::anchored_open(
            1920,
            1080,
            960.0,
            BAR_BOTTOM_FALLBACK,
            &controls,
            0,
            Some(Section::Wifi),
        )
        .max_scroll_for(&controls);
        assert!(max_scroll > 0);
        let last_layout = Layout::anchored_open(
            1920,
            1080,
            960.0,
            BAR_BOTTOM_FALLBACK,
            &controls,
            max_scroll,
            Some(Section::Wifi),
        );
        let mut last = view(&controls);
        last.open = Some(Section::Wifi);
        last.scroll = max_scroll;
        let last_scene = compose(last);
        assert!(drew(&last_scene, "Network 9"));
        let action = last_layout
            .device_action(&controls, 0, 9)
            .expect("last action is targetable");
        assert_eq!(
            last_layout.target_at(
                action.x + action.width * 0.5,
                action.y + action.height * 0.5,
                &controls
            ),
            Some(ControlTarget::Option { row: 0, option: 9 })
        );
        // The page really moved: the first card no longer stands whole in the viewport. It may
        // still show as a sliver the fold cuts, which is what says the list continues above.
        let viewport = last_layout
            .detail_viewport(&controls)
            .expect("wifi detail viewport");
        let first_card = last_layout.device(&controls, 0, 0);
        assert!(first_card.y < viewport.y);
        assert!(
            !last_scene
                .confined_text
                .iter()
                .any(|(clip, text)| text.content == "Network 0" && *clip != viewport)
        );
        assert!(last_layout.is_visible(&controls, 0));
    }

    #[test]
    fn scrolling_detail_never_moves_primary_controls() {
        let controls = [
            heading(ControlKind::Switch {
                on: true,
                state: "Enabled".into(),
            }),
            wifi_control(
                (0..10)
                    .map(|i| wifi_option(&format!("Network {i}")))
                    .collect(),
            ),
            Control {
                id: ControlId::OutputLevel,
                section: None,
                glyph: "volume",
                label: "Output level".into(),
                kind: ControlKind::Slider {
                    value: 50,
                    muted: false,
                    app: None,
                },
            },
        ];
        let open = Some(Section::Wifi);
        let zero = Layout::anchored_open(648, 648, 324.0, BAR_BOTTOM_FALLBACK, &controls, 0, open);
        let max = zero.max_scroll_for(&controls);
        let scrolled =
            Layout::anchored_open(648, 648, 324.0, BAR_BOTTOM_FALLBACK, &controls, max, open);
        assert_eq!(zero.row_for(&controls, 0), scrolled.row_for(&controls, 0));
        assert_eq!(zero.row_for(&controls, 2), scrolled.row_for(&controls, 2));
    }

    #[test]
    fn scrolling_moves_only_open_detail_rows() {
        let controls = [
            heading(ControlKind::Switch {
                on: true,
                state: "Enabled".into(),
            }),
            wifi_control(
                (0..10)
                    .map(|i| wifi_option(&format!("Network {i}")))
                    .collect(),
            ),
        ];
        let open = Some(Section::Wifi);
        let zero = Layout::anchored_open(648, 648, 324.0, BAR_BOTTOM_FALLBACK, &controls, 0, open);
        let max = zero.max_scroll_for(&controls);
        let scrolled =
            Layout::anchored_open(648, 648, 324.0, BAR_BOTTOM_FALLBACK, &controls, max, open);
        assert_eq!(zero.row_for(&controls, 0), scrolled.row_for(&controls, 0));
        assert!(scrolled.device(&controls, 1, 0).y < zero.device(&controls, 1, 0).y);
    }

    #[test]
    fn an_oversized_detail_row_stays_top_aligned_when_revealed() {
        let controls = [
            heading(ControlKind::Switch {
                on: true,
                state: "Enabled".into(),
            }),
            wifi_control(vec![wifi_option("Network")]),
        ];
        let layout = Layout::anchored_open(
            648,
            220,
            324.0,
            BAR_BOTTOM_FALLBACK,
            &controls,
            0,
            Some(Section::Wifi),
        );
        let viewport = layout
            .detail_viewport(&controls)
            .expect("wifi detail viewport");
        let card = layout.device(&controls, 1, 0);
        assert!(card.height > viewport.height);
        assert_eq!(card.y, viewport.y + DEVICE_GAP);
        assert_eq!(
            layout.reveal_target(&controls, ControlTarget::Option { row: 1, option: 0 }),
            0
        );
    }

    /// A list long enough to be cut, on a panel short enough to cut one entry through its own
    /// body rather than between two entries.
    fn cut_wifi_list() -> Vec<Control> {
        vec![
            heading(ControlKind::Switch {
                on: true,
                state: "Enabled".into(),
            }),
            wifi_control(
                (0..10)
                    .map(|index| wifi_option(&format!("Network {index}")))
                    .collect(),
            ),
        ]
    }

    /// The first card the viewport's lower edge cuts, and the whole card above it.
    fn cut_and_whole_cards(controls: &[Control], layout: Layout, viewport: Rect) -> (usize, usize) {
        let cut = (0..10)
            .find(|&option| {
                let entry = layout.device(controls, 1, option);
                entry.y < viewport.y + viewport.height
                    && entry.y + entry.height > viewport.y + viewport.height
            })
            .expect("a cut card");
        (cut, cut.checked_sub(1).expect("a whole card above it"))
    }

    /// The regression this whole arrangement exists for. A card the fold cuts paints every part it
    /// has — surface, name, meta line, action pill and the word inside that pill — each carrying
    /// the same viewport rect, so all of them stop at the same y. The word is the one that used to
    /// vanish: its baseline sits below the fold while the pill under it starts above, so filtering
    /// text by baseline left a painted capsule with nothing written in it.
    #[test]
    fn a_card_the_viewport_cuts_paints_every_one_of_its_parts() {
        let controls = cut_wifi_list();
        let layout = Layout::anchored_open(
            648,
            439,
            324.0,
            BAR_BOTTOM_FALLBACK,
            &controls,
            0,
            Some(Section::Wifi),
        );
        let viewport = layout
            .detail_viewport(&controls)
            .expect("wifi detail viewport");
        let (cut, whole) = cut_and_whole_cards(&controls, layout, viewport);
        let cut_card = layout.device(&controls, 1, cut);
        let whole_card = layout.device(&controls, 1, whole);
        let cut_action = layout.device_action(&controls, 1, cut).expect("an action");
        let whole_action = layout
            .device_action(&controls, 1, whole)
            .expect("an action");
        // The shape of the case: the card's top is inside the fold and its lower half — the meta
        // line and the word in the pill alike — is not.
        assert!(cut_card.y < viewport.y + viewport.height);
        assert!(cut_card.y + cut_card.height > viewport.y + viewport.height);
        let word_baseline = cut_action.text_baseline(VALUE_SIZE);
        assert!(
            word_baseline > viewport.y + viewport.height,
            "the word's baseline must fall past the fold, or the case is not the one that failed"
        );

        let mut open = view(&controls);
        open.open = Some(Section::Wifi);
        open.width = 648;
        open.height = 439;
        open.anchor_x = 324.0;
        let scene = compose(open);

        // Every part of the cut card, each confined by the one rect.
        let (cut_name, cut_meta) = entry_baselines(cut_card);
        assert!(confined_shape(&scene, viewport, cut_card));
        assert!(confined_shape(&scene, viewport, cut_action));
        assert!(confined(
            &scene,
            viewport,
            &format!("Network {cut}"),
            cut_name
        ));
        assert!(confined(&scene, viewport, "Available", cut_meta));
        assert!(confined(&scene, viewport, "Connect", word_baseline));

        // And every part of the whole card above it, on the same terms.
        let (whole_name, whole_meta) = entry_baselines(whole_card);
        assert!(confined_shape(&scene, viewport, whole_card));
        assert!(confined_shape(&scene, viewport, whole_action));
        assert!(confined(
            &scene,
            viewport,
            &format!("Network {whole}"),
            whole_name
        ));
        assert!(confined(&scene, viewport, "Available", whole_meta));
        assert!(confined(
            &scene,
            viewport,
            "Connect",
            whole_action.text_baseline(VALUE_SIZE)
        ));

        // Nothing of a detail row reaches the unclipped layer, which is what would paint past the
        // panel's own edge.
        assert!(
            !scene
                .text
                .iter()
                .any(|item| item.content.starts_with("Network "))
        );
    }

    /// A card wholly below the fold is a different case from one the fold cuts: it draws nothing,
    /// because there is no pixel of it inside the viewport to draw.
    #[test]
    fn a_card_entirely_past_the_fold_paints_nothing() {
        let controls = cut_wifi_list();
        let layout = Layout::anchored_open(
            648,
            439,
            324.0,
            BAR_BOTTOM_FALLBACK,
            &controls,
            0,
            Some(Section::Wifi),
        );
        let viewport = layout
            .detail_viewport(&controls)
            .expect("wifi detail viewport");
        let (cut, _) = cut_and_whole_cards(&controls, layout, viewport);
        let past = cut + 1;
        let card = layout.device(&controls, 1, past);
        assert!(card.y >= viewport.y + viewport.height);

        let mut open = view(&controls);
        open.open = Some(Section::Wifi);
        open.width = 648;
        open.height = 439;
        open.anchor_x = 324.0;
        let scene = compose(open);

        assert!(!scene.shapes.iter().any(|shape| shape.bounds == card));
        assert!(
            !scene
                .confined_text
                .iter()
                .any(|(_, item)| item.content == format!("Network {past}"))
        );
    }

    #[test]
    fn the_visible_sliver_of_a_cut_card_answers_a_press() {
        let controls = cut_wifi_list();
        let layout = Layout::anchored_open(
            648,
            439,
            324.0,
            BAR_BOTTOM_FALLBACK,
            &controls,
            0,
            Some(Section::Wifi),
        );
        let viewport = layout
            .detail_viewport(&controls)
            .expect("wifi detail viewport");
        let (cut, whole) = cut_and_whole_cards(&controls, layout, viewport);
        let cut_card = layout.device(&controls, 1, cut);
        let whole_action = layout
            .device_action(&controls, 1, whole)
            .expect("an action");
        // Aimed at the sliver of the cut card that is still inside the viewport — exactly where a
        // user who saw the fragment would press.
        let sliver = (cut_card.y + viewport.y + viewport.height) * 0.5;
        assert!(cut_card.contains(cut_card.x + 1.0, sliver));

        assert_eq!(
            layout.target_at(cut_card.x + 1.0, sliver, &controls),
            Some(ControlTarget::Entry {
                row: 1,
                option: cut
            })
        );
        // The half past the fold is drawn nowhere, so it answers nothing.
        assert_eq!(
            layout.target_at(
                cut_card.x + 1.0,
                viewport.y + viewport.height + 1.0,
                &controls
            ),
            None
        );
        assert_eq!(
            layout.target_at(
                whole_action.x + 1.0,
                whole_action.y + whole_action.height * 0.5,
                &controls
            ),
            Some(ControlTarget::Option {
                row: 1,
                option: whole
            })
        );
    }

    /// A scrolling list fills its viewport to the edge: the card the bottom cuts is shown cut,
    /// rather than withheld to keep the list on whole-card boundaries.
    #[test]
    fn the_wifi_list_paints_up_to_the_detail_viewport_bottom() {
        let controls = [
            heading(ControlKind::Switch {
                on: true,
                state: "Enabled".into(),
            }),
            wifi_control(
                (0..10)
                    .map(|i| wifi_option(&format!("Network {i}")))
                    .collect(),
            ),
        ];
        let mut view = view(&controls);
        view.open = Some(Section::Wifi);
        view.width = 648;
        view.height = 648;
        view.anchor_x = 324.0;
        let layout = Layout::anchored_open(
            648,
            648,
            324.0,
            BAR_BOTTOM_FALLBACK,
            &controls,
            0,
            Some(Section::Wifi),
        );
        let viewport = layout
            .detail_viewport(&controls)
            .expect("wifi detail viewport");
        let bottom = viewport.y + viewport.height;
        assert!(
            (0..10).any(|option| {
                let card = layout.device(&controls, 1, option);
                card.y < bottom && card.y + card.height > bottom
            }),
            "this panel cuts a card, which is what the rule has to answer for"
        );
        let scene = compose(view);
        let mut lowest = viewport.y;
        for option in 0..10 {
            let card = layout.device(&controls, 1, option);
            let painted = scene.shapes.iter().any(|shape| shape.bounds == card);
            assert_eq!(
                painted,
                card.y < bottom && card.y + card.height > viewport.y
            );
            if painted {
                lowest = lowest.max((card.y + card.height).min(bottom));
            }
        }
        assert_eq!(
            lowest, bottom,
            "the list leaves no unused strip of viewport"
        );
    }

    #[test]
    fn partial_detail_content_never_paints_or_targets_outside_viewport() {
        let controls = [
            heading(ControlKind::Switch {
                on: true,
                state: "Enabled".into(),
            }),
            wifi_control(
                (0..10)
                    .map(|i| wifi_option(&format!("Network {i}")))
                    .collect(),
            ),
        ];
        let layout = Layout::anchored_open(
            648,
            648,
            324.0,
            BAR_BOTTOM_FALLBACK,
            &controls,
            0,
            Some(Section::Wifi),
        );
        let viewport = layout
            .detail_viewport(&controls)
            .expect("wifi detail viewport");
        let scene = compose({
            let mut v = view(&controls);
            v.open = Some(Section::Wifi);
            v.width = 648;
            v.height = 648;
            v.anchor_x = 324.0;
            v
        });
        for option in 0..10 {
            let card = layout.device(&controls, 1, option);
            let shows = card.y < viewport.y + viewport.height && card.y + card.height > viewport.y;
            assert_eq!(confined_shape(&scene, viewport, card), shows);
        }
        // Every word an open section drew carries the rect that cuts it, and none of them was
        // left in the layer that draws whole.
        assert!(
            scene
                .confined_text
                .iter()
                .filter(|(_, item)| item.content.starts_with("Network "))
                .all(|(clip, _)| *clip == viewport)
        );
        assert!(
            !scene
                .text
                .iter()
                .any(|item| item.content.starts_with("Network "))
        );
        assert!(
            layout
                .target_at(viewport.x + 2.0, viewport.y - 1.0, &controls)
                .is_none()
        );
        assert!(
            layout
                .target_at(
                    viewport.x + 2.0,
                    viewport.y + viewport.height + 1.0,
                    &controls
                )
                .is_none()
        );
    }

    #[test]
    fn empty_wifi_list_adds_no_placeholder_height() {
        let controls = [wifi_control(Vec::new())];
        assert_eq!(Layout::max_scroll(&controls), 0);
        assert_eq!(Layout::visible_lines(&controls), 1);
        let layout = Layout::anchored_open(
            1920,
            1080,
            960.0,
            BAR_BOTTOM_FALLBACK,
            &controls,
            0,
            Some(Section::Wifi),
        );
        assert_eq!(layout.row_height(&controls, 0), 0.0);
        let scene = compose({
            let mut view = view(&controls);
            view.open = Some(Section::Wifi);
            view
        });
        assert!(!scene.text.iter().any(|text| text.content == "Network 0"));
        assert!(
            !scene
                .shapes
                .iter()
                .any(|shape| shape.bounds == layout.device(&controls, 0, 0))
        );
    }

    #[test]
    fn a_card_says_its_state_once() {
        // A compact report is drawn as a card, which already says its one fact under its own
        // name. Said again in the column a switch would occupy, it landed beside the title and
        // under it at the same time: "Ethernet Connected / Connected", overlapping.
        let controls = [Control {
            id: ControlId::Ethernet,
            section: None,
            glyph: "\u{f0200}",
            label: "Ethernet".into(),
            kind: ControlKind::Info {
                detail: None,
                state: "Connected".to_owned(),
                healthy: true,
            },
        }];

        let scene = compose(view(&controls));

        let said = scene
            .text
            .iter()
            .filter(|text| text.content == "Connected")
            .count();
        assert_eq!(said, 1, "the card states itself {said} times");
    }

    #[test]
    fn a_full_width_report_still_says_its_state() {
        // The other half of the same rule: a row too wide to be a card has no subtitle of its
        // own, so the column a switch would occupy is the only place its state is said at all.
        let controls = vec![info()];

        let scene = compose(view(&controls));

        assert_eq!(
            scene
                .text
                .iter()
                .filter(|text| text.content == "Connected")
                .count(),
            1
        );
        let state = scene
            .text
            .iter()
            .find(|text| text.content == "Connected")
            .expect("the trailing state is drawn");
        let constraint = state.constraint.expect("the trailing state is constrained");
        assert_eq!(constraint.alignment, TextAlignment::End);
        let row = Layout::anchored(1920, 1080, 960.0, &controls, 0).row_for(&controls, 0);
        assert_eq!(
            state.baseline.0 + constraint.maximum_width,
            row.x + row.width - REPORT_INSET
        );
        let interface = scene
            .text
            .iter()
            .find(|text| text.content == "enp6s0")
            .expect("the interface name is drawn");
        let address = scene
            .text
            .iter()
            .find(|text| text.content == "192.168.1.12")
            .expect("the address is drawn");
        assert_eq!(address.baseline.0, interface.baseline.0);
    }

    #[test]
    fn walking_the_panel_and_pointing_at_it_agree_about_every_control() {
        // The one thing that could go wrong here and not be visible: the walk is a second list
        // built to match the hit test, and two lists built to agree are two lists that can stop
        // agreeing. Every target the walk yields has to hit-test back to itself, or a key would
        // light one control up and act on another.
        let controls = every_control();
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);

        let targets = layout.targets(&controls);
        assert!(targets.len() > 5, "{} targets", targets.len());

        for target in targets {
            let row = Layout::target_row(target);
            // Only what is on the panel can be hit-tested; the walk deliberately reaches past
            // the fold, and the runtime scrolls what it lands on into view.
            if !layout.is_visible(&controls, row) {
                continue;
            }
            let Some(bounds) = center_of(layout, &controls, target) else {
                panic!("{target:?} has no rectangle of its own");
            };
            let hit = layout.target_at(
                bounds.x + bounds.width * 0.5,
                bounds.y + bounds.height * 0.5,
                &controls,
            );
            assert_eq!(
                hit,
                Some(target),
                "aiming at {target:?} resolved to {hit:?}"
            );
        }
    }

    #[test]
    fn a_reporting_card_is_as_pressable_as_a_switching_one() {
        // Ethernet, the output and the microphone are cards that report rather than switch —
        // and their bodies still open their sections, exactly as the reference's cards expand.
        let mut card = Control {
            id: ControlId::Ethernet,
            section: Some(Section::Ethernet),
            glyph: "\u{f0201}",
            label: "Ethernet".into(),
            kind: ControlKind::Info {
                detail: None,
                state: "Connected".to_owned(),
                healthy: true,
            },
        };
        card.section = Some(Section::Ethernet);
        let cards = [card];
        let layout = Layout::anchored(1920, 1080, 960.0, &cards, 0);

        assert!(
            layout.targets(&cards).contains(&ControlTarget::Chevron(0)),
            "the card's body answers"
        );
        let body = layout.card_body(&cards, 0);
        assert_eq!(
            layout.target_at(
                body.x + body.width * 0.5,
                body.y + body.height * 0.5,
                &cards
            ),
            Some(ControlTarget::Chevron(0))
        );
    }

    #[test]
    fn the_walk_reaches_every_row_that_answers_a_press() {
        // A control the walk cannot reach is one the keyboard cannot use at all.
        let controls = every_control();
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let reached: std::collections::HashSet<usize> = layout
            .targets(&controls)
            .into_iter()
            .map(Layout::target_row)
            .collect();

        for (index, control) in controls.iter().enumerate() {
            let answers = match &control.kind {
                // A report answers when it doubles as a control: the audio cards' badges mute,
                // the adapter's flips visibility, and any sectioned card's body opens it.
                ControlKind::Info { .. } => {
                    matches!(
                        control.id,
                        ControlId::BluetoothAdapter
                            | ControlId::Output
                            | ControlId::Input
                            | ControlId::Ethernet
                    ) || control.section.is_some()
                }
                ControlKind::Empty { .. } | ControlKind::Heading => false,
                ControlKind::Devices { options } => !options.is_empty(),
                ControlKind::Scan { .. } => pressable_scan(control),
                // A level drawn over hardware the machine does not have is inert, exactly as a
                // busy rescan is: the walk must not stop on either.
                ControlKind::Slider { .. } => control.can_act(),
                _ => true,
            };
            assert_eq!(
                reached.contains(&index),
                answers,
                "row {index} ({:?})",
                control.id
            );
        }
    }

    #[test]
    fn a_level_with_no_backlight_answers_neither_a_press_nor_a_drag() {
        // The slider stays drawn, dimmed, so the level line keeps its two-to-a-row shape on a
        // machine with no backlight — and `muted` is what dims it, exactly as the builder spells
        // it. Drawn is all it is: a drag it accepted would ask for a level the screen never took.
        let level = |muted| Control {
            id: ControlId::Brightness,
            section: None,
            glyph: "",
            label: "Brightness".into(),
            kind: ControlKind::Slider {
                value: 0,
                muted,
                app: None,
            },
        };
        let absent = vec![level(true)];
        let present = vec![level(false)];
        let layout = |controls: &[Control]| Layout::anchored(1920, 1080, 960.0, controls, 0);

        // Nothing on the absent backlight row can be walked onto (only the sidebar tabs and
        // header settings button remain), and nothing the pointer resolves anywhere along the row.
        let mut expected: Vec<ControlTarget> =
            Tab::ALL.into_iter().map(ControlTarget::Sidebar).collect();
        expected.push(ControlTarget::Settings);
        assert_eq!(layout(&absent).targets(&absent), expected);
        let row = layout(&absent).row_for(&absent, 0);
        for across in [0.1_f32, 0.5, 0.9] {
            assert_eq!(
                layout(&absent).target_at(
                    row.x + row.width * across,
                    row.y + row.height * 0.5,
                    &absent
                ),
                None,
                "the row answered at {across} of its width"
            );
        }
        assert!(absent[0].slide_intent(70).is_none());

        // The same row with a backlight behind it still answers, so what is refused is the
        // absent hardware rather than this control.
        assert!(
            layout(&present)
                .targets(&present)
                .contains(&ControlTarget::Track(0))
        );
        assert!(present[0].slide_intent(70).is_some());
    }

    fn every_control() -> Vec<Control> {
        super::super::model::controls(
            super::super::model::AudioInputs {
                state: AudioState {
                    sink: Endpoint {
                        volume: 40,
                        muted: false,
                        available: true,
                    },
                    source: Endpoint {
                        volume: 80,
                        muted: true,
                        available: true,
                    },
                },
                outputs: Vec::new(),
                inputs: Vec::new(),
                streams: Vec::new(),
            },
            None,
            &SystemServices {
                power_profile: Some(PowerProfile::Balanced),
                link: None,
                bluetooth: Some(BluetoothState::Powered),
                bluetooth_connected: 0,
                wireless_enabled: Some(true),
                wireless: None,
                avatar: None,
                name: None,
            },
            Vec::new(),
            super::super::model::BluetoothInputs::default(),
        )
    }

    #[test]
    fn no_two_controls_ever_overlap_and_all_of_them_fit() {
        // Folded, because that is the only list the panel ever draws: every section's contents
        // are in the list unfolded, and together they are longer than a panel by design.
        let controls = super::super::model::sectioned(every_control(), None);
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let placed: Vec<_> = (0..controls.len())
            .map(|index| layout.row_for(&controls, index))
            .collect();

        for row in &placed {
            assert!(row.x >= layout.panel.x);
            assert!(row.x + row.width <= layout.panel.x + layout.panel.width);
            assert!(row.y >= layout.panel.y);
            assert!(row.y + row.height <= layout.panel.y + layout.panel.height);
        }
        // Side by side is allowed now and stacked is allowed; occupying the same pixels is not.
        // Asserting on rectangles rather than on `y` alone is the difference between "nothing is
        // drawn over anything" and "everything is in one column", and only the first is true.
        for (a, first) in placed.iter().enumerate() {
            for second in &placed[a + 1..] {
                let apart = first.x + first.width <= second.x
                    || second.x + second.width <= first.x
                    || first.y + first.height <= second.y
                    || second.y + second.height <= first.y;
                assert!(apart, "{first:?} overlaps {second:?}");
            }
        }
    }

    #[test]
    fn slider_rails_run_on_the_outline_tone() {
        let slider = vec![Control {
            id: ControlId::OutputLevel,
            section: None,
            glyph: "\u{f028}",
            label: "Output volume".into(),
            kind: ControlKind::Slider {
                value: 50,
                muted: false,
                app: None,
            },
        }];
        let colors = Colors::resolve(&Theme::DEFAULT.palette);
        let scene = compose(view(&slider));

        // The rail is the reference's outline tone, darker than the wells prompts sit in.
        assert!(
            scene
                .shapes
                .iter()
                .any(|shape| shape.fill == colors.slider_track)
        );
        assert_eq!(colors.slider_track, Theme::DEFAULT.palette.border);
    }

    #[test]
    fn every_card_badge_including_the_wire_is_lit_by_state_alone() {
        let card = |id: ControlId, state: &str, healthy: bool| Control {
            id,
            section: None,
            glyph: "\u{eee8}",
            label: "Output".into(),
            kind: ControlKind::Info {
                detail: None,
                state: state.into(),
                healthy,
            },
        };
        let badge = |set: &[Control]| {
            let bounds = Layout::anchored(1920, 1080, 960.0, set, 0).glyph_for(set, 0);
            compose(view(set))
                .shapes
                .into_iter()
                .find(|shape| shape.bounds == bounds)
                .expect("a card fills its badge")
                .fill
        };

        // A muted endpoint is a card that is off, so its badge is the hole every off card has.
        assert_eq!(
            badge(&[card(ControlId::Output, "Muted", false)]),
            COLORS.panel
        );
        assert_eq!(
            badge(&[card(ControlId::Output, "50%", true)]),
            COLORS.accent
        );

        // The wire keeps the same rule instead of colouring what a press would do to it.
        assert_eq!(
            badge(&[card(ControlId::Ethernet, "Connected", true)]),
            COLORS.accent
        );
        assert_eq!(
            badge(&[card(ControlId::Ethernet, "Not connected", false)]),
            COLORS.panel
        );
    }

    #[test]
    fn a_muted_stream_glyph_wears_the_accent_of_the_toggle_holding_it() {
        let stream = vec![Control {
            id: ControlId::Stream(7),
            section: None,
            glyph: "\u{f0386}",
            label: "Music".into(),
            kind: ControlKind::Slider {
                value: 40,
                muted: true,
                app: None,
            },
        }];
        let scene = compose(view(&stream));
        let glyph = scene
            .text
            .iter()
            .find(|run| run.content == "\u{f0386}")
            .expect("the stream draws its mark");
        assert_eq!(glyph.style.color, COLORS.accent);
    }

    #[test]
    fn nothing_the_panel_draws_is_painted_in_the_error_role() {
        // The panel spends no red. Swept over the states that used to claim it — a silenced
        // endpoint, a live wire, a connected removable device, a muted stream — because those
        // are the ones a future edit would reach for it from again.
        let red = Theme::DEFAULT.palette.danger;
        let sets: Vec<Vec<Control>> = vec![
            every_control(),
            ethernet_open_controls(),
            vec![
                Control {
                    id: ControlId::Output,
                    section: None,
                    glyph: "\u{eee8}",
                    label: "Output".into(),
                    kind: ControlKind::Info {
                        detail: None,
                        state: "Muted".into(),
                        healthy: false,
                    },
                },
                Control {
                    id: ControlId::Ethernet,
                    section: None,
                    glyph: "\u{eee8}",
                    label: "Wired".into(),
                    kind: ControlKind::Info {
                        detail: None,
                        state: "Connected".into(),
                        healthy: true,
                    },
                },
                Control {
                    id: ControlId::Stream(7),
                    section: None,
                    glyph: "\u{f0386}",
                    label: "Music".into(),
                    kind: ControlKind::Slider {
                        value: 40,
                        muted: true,
                        app: None,
                    },
                },
                wifi_control(vec![
                    DeviceOption {
                        is_default: true,
                        removable: true,
                        meta: Some("Connected".into()),
                        ..wifi_option("Home")
                    },
                    DeviceOption {
                        action: RowAction::Switch,
                        is_default: true,
                        ..wifi_option("Profile")
                    },
                ]),
            ],
        ];

        for set in &sets {
            let scene = compose(view(set));
            let fills = scene
                .shapes
                .iter()
                .chain(&scene.overlays)
                .chain(&scene.underlays)
                .map(|shape| shape.fill);
            for fill in fills {
                assert_ne!(fill, red, "a shape kept the error role");
            }
            let inks = scene
                .text
                .iter()
                .chain(&scene.clipped_text)
                .chain(scene.confined_text.iter().map(|(_, run)| run))
                .map(|run| run.style.color)
                .chain(scene.icon_glyphs.iter().map(|glyph| glyph.style.color))
                .chain(
                    scene
                        .rotated_icon_glyphs
                        .iter()
                        .map(|glyph| glyph.glyph.style.color),
                )
                .chain(
                    scene
                        .clipped_icon_glyphs
                        .iter()
                        .map(|(_, glyph)| glyph.glyph.style.color),
                );
            for ink in inks {
                assert_ne!(ink, red, "a glyph kept the error role");
            }
        }
    }

    #[test]
    fn compact_controls_pair_two_to_a_line_and_the_rest_take_the_width() {
        let controls = every_control();
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let full = layout.content_pane().width - PANEL_PADDING * 2.0;

        for index in 0..controls.len() {
            let row = layout.row_for(&controls, index);
            if controls[index].is_compact() {
                // Half the width whether or not it found a partner: the last of an odd run sits
                // alone on the left rather than stretching into the column its neighbours use.
                assert_eq!(row.width, (full - ROW_GAP) * 0.5);
            } else {
                assert_eq!(row.width, full);
            }
        }

        // And an odd run really is odd, or the case above never happens and this test agrees
        // with itself about a rule it never reached. A cable appearing adds a card and flips
        // that parity, which is how the last card on the panel used to change shape.
        let odd: Vec<Control> = controls
            .iter()
            .filter(|control| control.is_compact())
            .take(3)
            .cloned()
            .collect();
        assert_eq!(odd.len(), 3);
        let layout = Layout::anchored(1920, 1080, 960.0, &odd, 0);
        for index in 0..odd.len() {
            assert_eq!(
                layout.row_for(&odd, index).width,
                (full - ROW_GAP) * 0.5,
                "the odd card keeps its half"
            );
        }
    }

    #[test]
    fn a_card_says_its_state_with_its_badge_and_the_line_under_its_name() {
        let controls = [heading(ControlKind::Switch {
            on: true,
            state: "Enabled".into(),
        })];
        let off = [heading(ControlKind::Switch {
            on: false,
            state: "Disabled".into(),
        })];
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let badge = |set: &[Control]| {
            let bounds = layout.glyph_for(set, 0);
            compose(View { ..view(set) })
                .shapes
                .into_iter()
                .find(|shape| shape.bounds == bounds)
                .expect("a card fills its badge")
                .fill
        };

        assert_eq!(badge(&controls), COLORS.accent);
        // Off sits on the panel's own floor, darker than the card — never a raised chip.
        assert_eq!(badge(&off), COLORS.panel);

        let words = |set: &[Control]| {
            compose(View { ..view(set) })
                .text
                .into_iter()
                .map(|text| text.content)
                .collect::<Vec<_>>()
        };
        assert!(words(&controls).contains(&"Enabled".to_owned()));
        assert!(words(&off).contains(&"Disabled".to_owned()));
    }

    #[test]
    fn a_card_draws_no_toggle_beside_what_its_badge_already_says() {
        let card = [heading(ControlKind::Switch {
            on: true,
            state: "Enabled".into(),
        })];
        let scene = compose(View { ..view(&card) });
        let switch = Layout::anchored(1920, 1080, 960.0, &card, 0).switch(&card, 0);

        // Three marks for one fact is two too many, and the first to disagree with the other two
        // the moment any of them is wrong.
        assert!(
            !scene.shapes.iter().any(|shape| shape.bounds == switch),
            "a card draws no separate toggle"
        );
    }

    #[test]
    fn a_hovered_card_lights_up_whole_rather_than_in_pieces() {
        let card = [Control {
            section: Some(Section::Bluetooth),
            ..heading(ControlKind::Switch {
                on: true,
                state: "Enabled".into(),
            })
        }];
        let colors = Colors::resolve(&Theme::DEFAULT.palette);
        let layout = Layout::anchored(1920, 1080, 960.0, &card, 0);
        let bounds = layout.row_for(&card, 0);

        let resting = compose(View { ..view(&card) });
        let hovered = compose(View {
            pointer_hover: Some(ControlTarget::Chevron(0)),
            ..view(&card)
        });

        // The fill under the whole card, not a chevron the card does not even draw.
        assert!(
            resting
                .shapes
                .iter()
                .any(|shape| shape.bounds == bounds && shape.fill == colors.row)
        );
        assert!(
            hovered
                .shapes
                .iter()
                .any(|shape| shape.bounds == bounds && shape.fill == colors.control.hover)
        );

        // Name and state come with it. A lit card states itself in the accent, and on the hover
        // fill that is the one line that would stop being legible.
        let ink = |scene: &OverlayScene, content: &str| {
            scene
                .text
                .iter()
                .find(|run| run.content == content)
                .expect("the card draws its name and its state")
                .style
                .color
        };
        assert_eq!(ink(&resting, "Wireless"), colors.text);
        assert_eq!(ink(&resting, "Enabled"), colors.accent);
        assert_eq!(ink(&hovered, "Wireless"), colors.on_accent);
        assert_eq!(ink(&hovered, "Enabled"), colors.on_accent);

        // The badge keeps its own hover: it turns the thing on, and the body opens its details.
        // A badge that lit with the body would promise the press it does not take.
        let badge = layout.glyph_for(&card, 0);
        for scene in [&resting, &hovered] {
            assert!(
                scene
                    .shapes
                    .iter()
                    .any(|shape| shape.bounds == badge && shape.fill == colors.accent)
            );
        }
    }

    #[test]
    fn a_cards_badge_toggles_and_its_body_opens_what_it_heads() {
        let card = [Control {
            section: Some(Section::Bluetooth),
            ..heading(ControlKind::Switch {
                on: true,
                state: "Enabled".into(),
            })
        }];
        let layout = Layout::anchored(1920, 1080, 960.0, &card, 0);
        let badge = layout.glyph_for(&card, 0);
        let body = layout.card_body(&card, 0);

        // Two gestures, two regions, and the badge wins where a press could mean either — a
        // press meant for a toggle must never open a list instead.
        assert_eq!(
            layout.target_at(badge.x + 1.0, badge.y + 1.0, &card),
            Some(ControlTarget::Glyph(0))
        );
        assert_eq!(
            layout.target_at(body.x + 1.0, body.y + 1.0, &card),
            Some(ControlTarget::Chevron(0))
        );
        assert!(body.x >= badge.x + badge.width);
    }

    #[test]
    fn a_card_that_heads_nothing_leaves_its_body_inert() {
        let card = [Control {
            section: None,
            ..heading(ControlKind::Switch {
                on: true,
                state: "Enabled".into(),
            })
        }];
        let layout = Layout::anchored(1920, 1080, 960.0, &card, 0);
        let body = layout.card_body(&card, 0);

        // There is nothing to open, so the body answers nothing rather than lighting up for a
        // press that would go on to do exactly that.
        assert_eq!(layout.target_at(body.x + 1.0, body.y + 1.0, &card), None);
    }

    #[test]
    fn a_quick_level_is_a_mark_and_a_track_and_nothing_else() {
        let quick = [Control {
            id: ControlId::Brightness,
            ..heading(ControlKind::Slider {
                value: 50,
                muted: false,
                app: None,
            })
        }];
        let scene = compose(View {
            open: None,
            ..view(&quick)
        });

        // No name and no reading: the mark is the name and the fill is the reading, so a word
        // and a percentage beside them would be the same two facts said twice.
        assert!(!scene.text.iter().any(|text| text.content == "Wireless"));
        assert!(!scene.text.iter().any(|text| text.content == "50%"));
        assert!(scene.text.iter().any(|text| text.content == quick[0].glyph));
    }

    #[test]
    fn a_handle_stays_wholly_on_its_track_at_both_ends() {
        let quick = [Control {
            section: None,
            ..heading(ControlKind::Slider {
                value: 0,
                muted: false,
                app: None,
            })
        }];
        let layout = Layout::anchored(1920, 1080, 960.0, &quick, 0);
        let track = layout.track(&quick, 0);

        // At nothing and at full the handle is still entirely on the track, which is what makes
        // both ends look like somewhere it can actually be put.
        for value in [0, 50, 100] {
            let handle = layout.handle(&quick, 0, value);
            assert!(handle.x >= track.x, "{value}% runs off the left");
            assert!(
                handle.x + handle.width <= track.x + track.width,
                "{value}% runs off the right"
            );
        }
        assert_eq!(layout.handle(&quick, 0, 0).x, track.x);
        assert_eq!(
            layout.handle(&quick, 0, 100).x + HANDLE_SIZE,
            track.x + track.width
        );
    }

    #[test]
    fn a_quick_level_that_heads_a_list_leaves_the_arrow_its_room() {
        let heads = [heading(ControlKind::Slider {
            value: 50,
            muted: false,
            app: None,
        })];
        let layout = Layout::anchored(600, 600, 300.0, &heads, 0);
        let track = layout.track(&heads, 0);

        // A track running under the chevron would be a track that cannot be dragged along its
        // last twenty pixels, which is exactly where "turn it all the way up" lives.
        let chevron = layout.chevron(&heads, 0).expect("a heading slider has one");
        assert!(track.x + track.width <= chevron.x);
    }

    /// Enough device rows to push the panel past its ceiling.
    fn tall() -> Vec<Control> {
        (0..24)
            .map(|index| Control {
                id: ControlId::Adapter(Adapter::Wired),
                section: None,
                glyph: "",
                label: format!("row {index}"),
                kind: ControlKind::Info {
                    detail: None,
                    state: "on".to_owned(),
                    healthy: true,
                },
            })
            .collect()
    }

    #[test]
    fn the_panel_never_grows_past_its_ceiling() {
        let controls = tall();
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);

        assert_eq!(layout.panel.height, PANEL_HEIGHT);
        // And it did need to be held back: without a ceiling these rows would have reached well
        // past it, which on a short display is a panel with controls nobody can get to.
        assert!(Layout::max_scroll(&controls) > 0);
    }

    #[test]
    fn scrolling_reaches_the_last_row_and_stops_there() {
        let controls = tall();
        let last = controls.len() - 1;

        assert!(!Layout::anchored(1920, 1080, 960.0, &controls, 0).is_visible(&controls, last));
        let end = Layout::max_scroll(&controls);
        assert!(Layout::anchored(1920, 1080, 960.0, &controls, end).is_visible(&controls, last));
        // Past the end changes nothing: a panel that kept scrolling into blank space would look
        // like it had more to show and then never show it.
        assert_eq!(
            Layout::anchored(1920, 1080, 960.0, &controls, end + 9).panel,
            Layout::anchored(1920, 1080, 960.0, &controls, end).panel
        );
    }

    #[test]
    fn a_row_off_the_panel_is_neither_drawn_nor_pressable() {
        let controls = tall();
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let last = controls.len() - 1;
        let offscreen = layout.row_for(&controls, last);

        // Overlay text carries no clip, so anything off the panel has to be left out rather than
        // cut off — and a row nobody can see must not answer a press either.
        assert!(!layout.is_visible(&controls, last));
        assert_eq!(
            layout.target_at(offscreen.x + 1.0, offscreen.y + 1.0, &controls),
            None
        );
        let drawn = compose(View { ..view(&controls) });
        assert!(
            !drawn
                .text
                .iter()
                .any(|text| text.content == controls[last].label)
        );
    }

    #[test]
    fn a_panel_that_fits_shows_everything_and_scrolls_nowhere() {
        let controls = [heading(ControlKind::Switch {
            on: true,
            state: "Enabled".into(),
        })];

        assert_eq!(Layout::max_scroll(&controls), 0);
        assert!(Layout::anchored(1920, 1080, 960.0, &controls, 0).is_visible(&controls, 0));
    }

    #[test]
    fn a_glyph_and_a_track_are_separate_targets() {
        let controls = every_control();
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let glyph = layout.glyph_for(&controls, 0);
        let track = layout.track(&controls, 0);

        // A bare slider's mark is decoration, exactly as the reference draws it: pressing it
        // does nothing, and muting lives on the card badges. The bar still sets the level.
        assert_eq!(
            layout.target_at(glyph.x + 1.0, glyph.y + 1.0, &controls),
            None
        );
        assert_eq!(
            layout.target_at(track.x + 1.0, track.y + 1.0, &controls),
            Some(ControlTarget::Track(0))
        );
    }

    #[test]
    fn a_press_along_a_track_maps_to_the_percentage_under_it() {
        let controls = every_control();
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let track = layout.track(&controls, 0);

        assert_eq!(layout.percent_at(&controls, 0, track.x), 0);
        assert_eq!(layout.percent_at(&controls, 0, track.x + track.width), 100);
        assert_eq!(
            layout.percent_at(&controls, 0, track.x + track.width * 0.5),
            50
        );
        // Off either end clamps rather than wrapping or overflowing.
        assert_eq!(layout.percent_at(&controls, 0, track.x - 500.0), 0);
        assert_eq!(
            layout.percent_at(&controls, 0, track.x + track.width + 500.0),
            100
        );
    }

    #[test]
    fn a_switch_press_resolves_to_its_own_row() {
        let controls = every_control();
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let wireless = controls
            .iter()
            .position(|control| matches!(control.kind, ControlKind::Switch { .. }))
            .expect("a switch exists");
        // The badge is the switch now, so pressing it is what toggling looks like — and it
        // resolves to its own row rather than to whichever one happens to share its line.
        let badge = layout.glyph_for(&controls, wireless);

        assert_eq!(
            layout.target_at(badge.x + 1.0, badge.y + 1.0, &controls),
            Some(ControlTarget::Glyph(wireless))
        );
    }

    #[test]
    fn empty_bar_space_is_inert() {
        let controls = every_control();
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);

        assert_eq!(layout.target_at(0.0, 0.0, &controls), None);
    }

    #[test]
    fn a_panel_with_nothing_to_control_says_so() {
        let scene = compose(View {
            open: None,
            pointer_hover: None,
            avatar: None,
            ..view(&[])
        });

        assert!(
            scene
                .text
                .iter()
                .any(|text| text.content == "Nothing to control here")
        );
    }

    #[test]
    fn a_muted_slider_dims_its_glyph_without_losing_its_level() {
        let controls = every_control();
        // Scrolled to the tail: the input rows sit past the fold now that the audio sections
        // carry their headings, and a row past the fold is not drawn at all.
        let scroll = Layout::max_scroll(&controls);
        let scene = compose(View {
            open: None,
            pointer_hover: None,
            avatar: None,
            scroll,
            ..view(&controls)
        });
        let colors = Colors::resolve(&Theme::DEFAULT.palette);

        // The microphone is muted at eighty percent: the mark says silenced, and the level it
        // comes back to on unmute is still drawn — dimmed, but there.
        let muted = controls
            .iter()
            .position(|control| control.id == ControlId::InputVolume)
            .expect("the fixture has a microphone level");
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, scroll);
        // Found by where it sits, not only by what it says: the card that names the microphone
        // carries the same mark, and it is drawn lit rather than dimmed.
        let row = layout.row_for(&controls, muted);
        let glyph = scene
            .text
            .iter()
            .find(|text| {
                text.content == controls[muted].glyph
                    && text.baseline.1 >= row.y
                    && text.baseline.1 <= row.y + row.height
            })
            .expect("the muted glyph is drawn");
        assert_eq!(glyph.style.color, colors.text_muted);

        let handle = layout.handle(&controls, muted, 80);
        let drawn = scene
            .shapes
            .iter()
            .find(|shape| shape.bounds == handle)
            .expect("a muted level still shows where it is");
        assert_eq!(drawn.fill, colors.text_muted);
        // And it is somewhere along the track rather than at either end, which is what "eighty
        // percent, dimmed" has to look like for the number to have survived the mute.
        let track = layout.track(&controls, muted);
        assert!(handle.x > track.x);
        assert!(handle.x + handle.width <= track.x + track.width);
    }

    #[test]
    fn a_user_with_no_picture_still_gets_the_same_header() {
        let without = compose(View {
            open: None,
            pointer_hover: None,
            avatar: None,
            ..view(&[])
        });
        let with = compose(View {
            open: None,
            pointer_hover: None,
            avatar: Some(std::path::Path::new("/home/example/.face")),
            ..view(&[])
        });

        // The name sits in the same place either way. A card that reflowed depending on whether
        // a picture was set would look different on two machines for no reason anyone could name.
        let name = |scene: &OverlayScene| {
            scene
                .text
                .iter()
                .find(|text| text.content == "Logged in")
                .expect("the card names whoever is logged in")
                .baseline
        };
        assert_eq!(name(&without), name(&with));
        // No picture is still a person: the card keeps its circle rather than leaving the ring
        // around a hole.
        assert!(without.images.is_empty());
        assert_eq!(with.images.len(), 1);
    }

    #[test]
    fn the_profile_header_places_a_settings_button_in_its_top_right_corner() {
        let controls = [info()];
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let card = layout.header_card();
        let button = layout.settings_button();

        assert_eq!(button.x + button.width, card.x + card.width - PANEL_PADDING);
        assert_eq!(button.y, card.y + PANEL_PADDING);
        assert_eq!(button.width, SETTINGS_BUTTON_SIZE);
        assert_eq!(button.height, SETTINGS_BUTTON_SIZE);
        assert_eq!(
            layout.target_at(
                button.x + button.width * 0.5,
                button.y + button.height * 0.5,
                &controls,
            ),
            Some(ControlTarget::Settings)
        );
        assert!(layout.targets(&controls).contains(&ControlTarget::Settings));

        let scene = compose(View {
            name: Some("dioby"),
            uptime: Some("up 3 hours"),
            ..view(&controls)
        });
        let button_shape = scene
            .shapes
            .iter()
            .find(|shape| shape.bounds == button)
            .expect("settings button circle rendered");
        assert_eq!(
            button_shape.fill,
            Colors::resolve(&Theme::DEFAULT.palette).panel
        );
        assert!(scene.icon_glyphs.iter().any(|glyph| {
            glyph.content == GLYPH_SETTINGS
                && glyph.visual_bounds == button
                && glyph.style.size == SETTINGS_GLYPH_SIZE
        }));
        let name = scene
            .text
            .iter()
            .find(|text| text.content == "dioby")
            .expect("user name rendered");
        let name_width = name.constraint.as_ref().expect("constrained").maximum_width;
        assert!(
            name.baseline.0 + name_width <= button.x,
            "user name box must stop before the settings button"
        );
    }

    #[test]
    fn the_picture_is_drawn_as_a_circle() {
        let scene = compose(View {
            open: None,
            pointer_hover: None,
            avatar: Some(std::path::Path::new("/home/example/.face")),
            ..view(&[])
        });

        // A full corner radius on a square is a circle, which is how a person is drawn rather
        // than a picture.
        let image = &scene.images[0];
        assert_eq!(image.bounds.width, image.bounds.height);
        assert_eq!(image.corner_radius, image.bounds.width * 0.5);
    }

    #[test]
    fn an_info_rows_reading_stays_clear_of_its_own_label() {
        // The state sits in the column a switch would occupy. Overlapping the label would put an
        // address and a state on top of each other on exactly the row somebody is squinting at.
        let controls = [info()];
        let layout = Layout::anchored(600, 600, 300.0, &controls, 0);
        let row = layout.row_for(&controls, 0);
        let glyph = layout.glyph_for(&controls, 0);

        let state_left = row.x + row.width - REPORT_INSET - STATE_WIDTH;
        assert!(state_left > glyph.x + glyph.width);
        assert!(state_left + STATE_WIDTH <= row.x + row.width);
    }

    #[test]
    fn an_adapter_report_keeps_the_same_air_at_both_of_its_ends() {
        // It has no plate to hold its contents off the panel, so this inset is the only thing
        // doing it — and the same step at both ends, because a mark tucked in while the state
        // word hugged the edge would read as a row that had slipped sideways. Its neighbours
        // draw inside a plate and keep their own, narrower inset; this row must not have moved
        // them.
        let controls = [info()];
        let layout = Layout::anchored(600, 600, 300.0, &controls, 0);
        let row = layout.row_for(&controls, 0);
        let glyph = layout.glyph_for(&controls, 0);

        assert_eq!(REPORT_INSET, Theme::DEFAULT.metrics.space.xxl);
        assert_eq!(glyph.x, row.x + Theme::DEFAULT.metrics.space.xxl);

        let scene = compose(view(&controls));
        let state = scene
            .text
            .iter()
            .find(|text| text.content == "Connected")
            .expect("the trailing state is drawn");
        let constraint = state.constraint.expect("the trailing state is constrained");
        let panel_row = Layout::anchored(1920, 1080, 960.0, &controls, 0).row_for(&controls, 0);
        assert_eq!(
            state.baseline.0 + constraint.maximum_width,
            panel_row.x + panel_row.width - Theme::DEFAULT.metrics.space.xxl
        );

        // The card beside it is untouched: its badge still sits at the plate's own 6px inset,
        // and every plated row still measures from `TRACK_INSET`.
        let card = [heading(ControlKind::Switch {
            on: true,
            state: "Enabled".into(),
        })];
        let card_layout = Layout::anchored(600, 600, 300.0, &card, 0);
        let badge = card_layout.glyph_for(&card, 0);
        assert_eq!(badge.x, card_layout.row_for(&card, 0).x + 6.0);
        assert_eq!(TRACK_INSET, Theme::DEFAULT.metrics.space.lg);
    }

    #[test]
    fn nothing_on_an_info_row_answers_a_press() {
        // It reports; it does not control. A hover that lit up would be promising otherwise.
        let controls = [info()];
        let layout = Layout::anchored(600, 600, 300.0, &controls, 0);
        let row = layout.row_for(&controls, 0);

        assert_eq!(
            layout.target_at(
                row.x + row.width - 20.0,
                row.y + row.height * 0.5,
                &controls
            ),
            None
        );
    }

    #[test]
    fn an_info_row_is_taller_than_a_control_and_centers_in_all_of_it() {
        // It stacks a name over a reading where a control keeps one line, so the reference gives
        // it its own height rather than squeezing two lines into the space made for one.
        let controls = [info(), slider()];
        let layout = Layout::anchored(600, 600, 300.0, &controls, 0);

        assert_eq!(layout.row_for(&controls, 0).height, INFO_HEIGHT);
        assert_eq!(layout.row_for(&controls, 1).height, ROW_HEIGHT);

        // And its marks center in the row they were given, not in the shorter one beside them.
        for index in 0..controls.len() {
            let row = layout.row_for(&controls, index);
            let glyph = layout.glyph_for(&controls, index);
            assert_eq!(
                glyph.y - row.y,
                row.y + row.height - (glyph.y + glyph.height)
            );
        }

        // A device list keeps its badge at the top: centered in the whole row it would sit
        // halfway down the entries with nothing beside it.
        let listed = remembered();
        let list_layout = Layout::anchored(600, 600, 300.0, &listed, 0);
        let row = list_layout.row_for(&listed, 0);
        let glyph = list_layout.glyph_for(&listed, 0);
        assert!(glyph.y + glyph.height < row.y + row.height * 0.5);
    }

    /// The ink one line of UI text of `size` covers.
    ///
    /// Asked of the shell's own centering rule rather than restated: centered in a rect of no
    /// height, a line's baseline sits exactly half its ink below the middle.
    fn ink(size: f32) -> f32 {
        Rect::new(0.0, 0.0, 0.0, 0.0).text_baseline(size) * 2.0
    }

    /// How far a block's ink sits from the middle of the band it was drawn in — zero is centered,
    /// and the sign says which way it is out.
    fn block_offset(band: Rect, title: f32, baselines: (f32, Option<f32>)) -> f32 {
        let (first, last) = baselines;
        (first - ink(title) + last.unwrap_or(first)) * 0.5 - (band.y + band.height * 0.5)
    }

    /// Where one drawn word's baseline sits, in whichever layer the panel put it.
    fn baseline_of(scene: &OverlayScene, content: &str) -> f32 {
        scene
            .text
            .iter()
            .chain(scene.confined_text.iter().map(|(_, item)| item))
            .find(|item| item.content == content)
            .unwrap_or_else(|| panic!("{content} is drawn"))
            .baseline
            .1
    }

    /// Half a pixel of slack, which is finer than anything the panel can draw a difference in.
    const CENTERED: f32 = 0.5;

    /// The wired adapter with its cable out: it knows its own name and has no address to put
    /// under it.
    fn info_without_detail() -> Control {
        Control {
            kind: ControlKind::Info {
                detail: None,
                state: "No cable".to_owned(),
                healthy: false,
            },
            ..info()
        }
    }

    #[test]
    fn a_report_centers_its_block_with_one_line_and_with_two() {
        // The case the panel got wrong: connected, the Ethernet report stacks an interface name
        // over an address; unplugged there is no address at all, and the lone name used to keep
        // the place the upper of two lines had — sitting in the row's top half.
        let paired = [info()];
        let lone = [info_without_detail()];
        let paired_row = Layout::anchored(1920, 1080, 960.0, &paired, 0).row_for(&paired, 0);
        let lone_row = Layout::anchored(1920, 1080, 960.0, &lone, 0).row_for(&lone, 0);

        // The row's own height is untouched, so nothing above or below it moves.
        assert_eq!(paired_row.height, INFO_HEIGHT);
        assert_eq!(lone_row.height, INFO_HEIGHT);

        let with_address = compose(view(&paired));
        let name = baseline_of(&with_address, "enp6s0");
        let address = baseline_of(&with_address, "192.168.1.12");
        assert!(
            block_offset(paired_row, LABEL_SIZE, (name, Some(address))).abs() < CENTERED,
            "the pair is off center by {}",
            block_offset(paired_row, LABEL_SIZE, (name, Some(address)))
        );

        let without_address = compose(view(&lone));
        assert!(!drew(&without_address, "192.168.1.12"));
        let alone = baseline_of(&without_address, "enp6s0");
        assert!(
            block_offset(lone_row, LABEL_SIZE, (alone, None)).abs() < CENTERED,
            "the lone name is off center by {}",
            block_offset(lone_row, LABEL_SIZE, (alone, None))
        );
        // And it is not merely where the first of two lines was, which is what looked wrong.
        assert!(alone > name);
    }

    #[test]
    fn a_card_centers_its_name_over_its_state() {
        // Every compact card is this shape: a title with one line under it saying what state the
        // thing is in. The pair centers in the card's own height.
        let controls = [heading(ControlKind::Switch {
            on: true,
            state: "Enabled".into(),
        })];
        let row = Layout::anchored(1920, 1080, 960.0, &controls, 0).row_for(&controls, 0);
        let scene = compose(view(&controls));

        assert_eq!(row.height, ROW_HEIGHT);
        let title = baseline_of(&scene, "Wireless");
        let state = baseline_of(&scene, "Enabled");
        assert!(block_offset(row, CARD_TITLE_SIZE, (title, Some(state))).abs() < CENTERED);
    }

    #[test]
    fn the_user_card_centers_its_name_whether_or_not_it_knows_the_uptime() {
        // The same rule at the top of the panel: a machine that cannot say how long it has been
        // up leaves this card one line, and that line centers beside the picture.
        let controls = [info()];
        let panel = Layout::anchored(1920, 1080, 960.0, &controls, 0).panel;
        let card = Rect::new(
            panel.x + PANEL_PADDING,
            panel.y + PANEL_PADDING,
            panel.width - PANEL_PADDING * 2.0,
            HEADER_HEIGHT,
        );

        let told = compose(View {
            name: Some("dioby"),
            uptime: Some("up 3 hours"),
            ..view(&controls)
        });
        let name = baseline_of(&told, "dioby");
        let uptime = baseline_of(&told, "up 3 hours");
        assert!(block_offset(card, USER_NAME_SIZE, (name, Some(uptime))).abs() < CENTERED);

        let untold = compose(View {
            name: Some("dioby"),
            ..view(&controls)
        });
        let alone = baseline_of(&untold, "dioby");
        assert!(block_offset(card, USER_NAME_SIZE, (alone, None)).abs() < CENTERED);
        assert!(alone > name);
    }

    #[test]
    fn a_device_entry_centers_its_block_with_and_without_a_meta_line() {
        // An entry's meta line is optional, so the same two shapes appear here: a name over what
        // the device is doing, and a name that is the whole story.
        let listed = remembered();
        let layout = Layout::anchored(1920, 1080, 960.0, &listed, 0);
        let entry = layout.device(&listed, 0, 0);
        let scene = compose(view(&listed));
        let name = baseline_of(&scene, "Headphones");
        let meta = baseline_of(&scene, "Paired · Disconnected");
        assert_eq!(entry.height, DEVICE_HEIGHT);
        assert!(block_offset(entry, VALUE_SIZE, (name, Some(meta))).abs() < CENTERED);

        let mut bare = remembered();
        let ControlKind::Devices { options } = &mut bare[0].kind else {
            panic!("the fixture is a device list");
        };
        options[0].meta = None;
        let bare_layout = Layout::anchored(1920, 1080, 960.0, &bare, 0);
        let bare_entry = bare_layout.device(&bare, 0, 0);
        let bare_scene = compose(view(&bare));
        let alone = baseline_of(&bare_scene, "Headphones");
        assert_eq!(bare_entry.height, DEVICE_HEIGHT);
        assert!(block_offset(bare_entry, VALUE_SIZE, (alone, None)).abs() < CENTERED);
    }

    #[test]
    fn an_empty_card_centers_the_pair_it_draws() {
        let controls = [empty()];
        let row = Layout::anchored(1920, 1080, 960.0, &controls, 0).row_for(&controls, 0);
        let scene = compose(view(&controls));

        assert_eq!(row.height, EMPTY_HEIGHT);
        let title = baseline_of(&scene, "No devices found");
        let detail = baseline_of(&scene, "Turn on scanning to find devices nearby");
        assert!(block_offset(row, LABEL_SIZE, (title, Some(detail))).abs() < CENTERED);
    }

    #[test]
    fn a_row_with_one_line_and_a_control_centers_that_line() {
        // A switch that is not a card says nothing under its name, so the name is the whole
        // block — level with the toggle at the far end, which centers in the same band.
        let controls = [scan_switch(false)];
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let row = layout.row_for(&controls, 0);
        let switch = layout.switch(&controls, 0);
        let scene = compose(view(&controls));

        assert_eq!(row.height, ROW_HEIGHT);
        let label = baseline_of(&scene, "Scan for devices");
        assert!(block_offset(row, LABEL_SIZE, (label, None)).abs() < CENTERED);
        assert!(
            ((switch.y + switch.height * 0.5) - (row.y + row.height * 0.5)).abs() < CENTERED,
            "the control it stands beside centers in the same band"
        );
    }

    /// A level answers where it is drawn, not everywhere the row it sits in reaches.
    #[test]
    fn a_level_answers_its_track_rather_than_its_whole_row() {
        let controls = [Control {
            id: ControlId::Stream(1),
            ..slider()
        }];
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let row = layout.row_for(&controls, 0);
        let track = layout.track(&controls, 0);
        let x = track.x + track.width * 0.5;

        assert_eq!(
            layout.target_at(x, track.y + track.height * 0.5, &controls),
            Some(ControlTarget::Track(0)),
            "the track itself answers"
        );
        assert_ne!(
            layout.target_at(x, row.y + 1.0, &controls),
            Some(ControlTarget::Track(0)),
            "the top of the row, where the name is, does not"
        );
        // And it is still reachable without being aimed at: the handle is fourteen pixels and
        // the area is wider than that on both sides of the track's middle.
        assert_eq!(
            layout.target_at(
                x,
                track.y + track.height * 0.5 - HANDLE_SIZE * 0.5,
                &controls
            ),
            Some(ControlTarget::Track(0)),
        );
    }

    /// A level is the one row that does not center its name, and it must stay that way.
    #[test]
    fn a_levels_name_stays_above_its_own_track() {
        // A stream's level, which is named because it is one of several — the two quick levels
        // at the top of the panel draw no name at all.
        let controls = [Control {
            id: ControlId::Stream(1),
            ..slider()
        }];
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let row = layout.row_for(&controls, 0);
        let track = layout.track(&controls, 0);
        let scene = compose(view(&controls));

        let label = baseline_of(&scene, "Volume");
        assert!(
            label < track.y,
            "a centered name would be drawn across the track"
        );
        assert!(block_offset(row, LABEL_SIZE, (label, None)) < -CENTERED);
    }

    #[test]
    fn a_cards_inset_is_a_step_on_the_shared_scale() {
        // The air between a card's edge and its content is a step on the theme's scale rather
        // than a number chosen here, so retuning the scale retunes the panel.
        assert_eq!(TRACK_INSET, Theme::DEFAULT.metrics.space.lg);
    }

    #[test]
    fn a_cards_inset_keeps_every_word_and_control_inside_its_row() {
        // A wider inset eats the room the text has, and the row heights are fixed: nothing may
        // end up measured past the edge it was inset from.
        let controls = vec![
            info(),
            info_without_detail(),
            empty(),
            scan_switch(false),
            slider(),
            heading(ControlKind::Switch {
                on: true,
                state: "Enabled".into(),
            }),
        ];
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let scene = compose(view(&controls));

        for index in 0..controls.len() {
            let row = layout.row_for(&controls, index);
            assert!(row.width > 0.0, "row {index} has no room left for anything");
        }
        for item in &scene.text {
            let constraint = item.constraint.expect("panel text is constrained");
            assert!(
                constraint.maximum_width >= 0.0,
                "{:?} was measured to a negative width",
                item.content
            );
            assert!(
                item.baseline.0 + constraint.maximum_width
                    <= layout.panel.x + layout.panel.width - PANEL_PADDING + 0.5,
                "{:?} is measured past the panel's own inset",
                item.content
            );
        }
    }

    #[test]
    fn only_a_scan_that_is_running_says_it_is_running() {
        let scanning = [scan_switch(true)];
        let idle = [scan_switch(false)];
        let layout = Layout::anchored(600, 600, 300.0, &scanning, 0);
        let badge = layout.glyph_for(&scanning, 0);

        let scene = compose(View {
            spin: 0.25,
            width: 600,
            height: 600,
            anchor_x: 300.0,
            ..view(&scanning)
        });
        assert_eq!(scene.rotated_icon_glyphs.len(), 1);
        assert_eq!(scene.rotated_icon_glyphs[0].turns, 0.25);
        assert_eq!(scene.rotated_icon_glyphs[0].glyph.visual_bounds, badge);

        let idle = compose(View {
            width: 600,
            height: 600,
            anchor_x: 300.0,
            ..view(&idle)
        });
        assert!(idle.rotated_icon_glyphs.is_empty());
    }

    fn scan_switch(discovering: bool) -> Control {
        Control {
            id: ControlId::BluetoothScan,
            section: None,
            glyph: "",
            label: "Scan for devices".into(),
            kind: ControlKind::Switch {
                on: discovering,
                state: if discovering { "Scanning" } else { "Idle" }.into(),
            },
        }
    }

    #[test]
    fn an_empty_list_is_a_card_that_says_so_rather_than_a_gap() {
        let controls = [empty()];
        let layout = Layout::anchored(600, 600, 300.0, &controls, 0);
        let row = layout.row_for(&controls, 0);
        let scene = compose(View {
            width: 600,
            height: 600,
            anchor_x: 300.0,
            ..view(&controls)
        });

        // Its own height: two lines and no control needs less room than an info row and more
        // than one line of text.
        assert_eq!(row.height, EMPTY_HEIGHT);

        // Both lines are drawn, across the whole row rather than indented to a badge that is not
        // there — and no badge is drawn at all.
        let title = scene
            .text
            .iter()
            .find(|run| run.content == "No devices found")
            .expect("the card names what found nothing");
        let detail = scene
            .text
            .iter()
            .find(|run| run.content == "Turn on scanning to find devices nearby")
            .expect("the card says what to do about it");
        assert_eq!(title.baseline.0, detail.baseline.0);
        assert_eq!(title.baseline.0, row.x + TRACK_INSET);
        assert!(detail.baseline.1 > title.baseline.1);
        assert!(
            !scene
                .text
                .iter()
                .any(|run| run.content == controls[0].glyph)
        );

        // And nothing on it answers a press: it reports an absence, it does not control one.
        for point in [
            (row.x + 4.0, row.y + 4.0),
            (row.x + row.width * 0.5, row.y + row.height * 0.5),
            (row.x + row.width - 4.0, row.y + row.height - 4.0),
        ] {
            assert_eq!(layout.target_at(point.0, point.1, &controls), None);
        }
    }

    #[test]
    fn the_panel_hangs_under_the_bar_centered_on_its_module() {
        // Never in the middle of the screen: the panel belongs to the bar module that opened
        // it, so it hangs just under the bar, centered on that module's x.
        let controls = [empty()];
        let layout = Layout::anchored(1920, 1080, 1500.0, &controls, 0);
        assert_eq!(layout.panel.y, BAR_BOTTOM_FALLBACK + PANEL_GAP);
        assert_eq!(layout.panel.x, 1500.0 - PANEL_WIDTH * 0.5);

        // Until an edge pushes back, on either side.
        assert_eq!(
            Layout::anchored(1920, 1080, 1900.0, &controls, 0).panel.x,
            1920.0 - PANEL_WIDTH - EDGE_MARGIN
        );
        assert_eq!(
            Layout::anchored(1920, 1080, 0.0, &controls, 0).panel.x,
            EDGE_MARGIN
        );
    }

    fn empty() -> Control {
        Control {
            id: ControlId::BluetoothDevices,
            section: None,
            glyph: "\u{f00b1}",
            label: "No devices found".into(),
            kind: ControlKind::Empty {
                detail: "Turn on scanning to find devices nearby".into(),
            },
        }
    }

    fn slider() -> Control {
        Control {
            id: ControlId::OutputVolume,
            section: None,
            glyph: "",
            label: "Volume".into(),
            kind: ControlKind::Slider {
                value: 50,
                muted: false,
                app: None,
            },
        }
    }

    #[test]
    fn sidebar_lists_all_seven_tabs_in_order_and_hit_tests_cleanly() {
        let controls = [slider()];
        let layout = Layout::anchored_tab(
            1920,
            1080,
            960.0,
            BAR_BOTTOM_FALLBACK,
            Tab::Home,
            &controls,
            0,
        );
        let sidebar = layout.sidebar_pane();
        let content = layout.content_pane();
        assert_eq!(sidebar.width, SIDEBAR_WIDTH);
        assert_eq!(content.x, sidebar.x + sidebar.width);
        assert_eq!(sidebar.width + content.width, PANEL_WIDTH);

        let mut prev_bottom = layout.panel.y;
        for tab in Tab::ALL {
            let button = layout.sidebar_button(tab);
            assert!(button.x >= sidebar.x && button.x + button.width <= sidebar.x + sidebar.width);
            assert!(button.y >= prev_bottom);
            prev_bottom = button.y + button.height;
            assert_eq!(
                layout.target_at(
                    button.x + button.width * 0.5,
                    button.y + button.height * 0.5,
                    &controls,
                ),
                Some(ControlTarget::Sidebar(tab))
            );
        }
        assert!(prev_bottom <= layout.panel.y + layout.panel.height);
    }

    #[test]
    fn section_tab_draws_title_and_expands_single_header_card_to_full_content_width() {
        let wifi = Control {
            id: ControlId::Wireless,
            section: None,
            glyph: "\u{f05a9}",
            label: "Wi-Fi".into(),
            kind: ControlKind::Switch {
                on: true,
                state: "HomeNet".into(),
            },
        };
        let controls = [wifi];
        let layout = Layout::anchored_tab(
            1920,
            1080,
            960.0,
            BAR_BOTTOM_FALLBACK,
            Tab::Wifi,
            &controls,
            0,
        );
        let row = layout.row_for(&controls, 0);
        let content = layout.content_pane();
        assert_eq!(row.width, content.width - PANEL_PADDING * 2.0);
        assert!(row.y >= layout.tab_header().y + layout.tab_header().height);
        assert!(layout.panel.height >= SIDEBAR_MIN_HEIGHT);

        let scene = compose_tab(
            view(&controls),
            Tab::Wifi,
            Language::En,
            None,
            None,
            None,
            SidebarIndicators::default(),
        );
        assert!(scene.text.iter().any(|run| run.content == "Wi-Fi"));
    }

    #[test]
    fn active_sidebar_and_dnd_keep_focus_but_yield_the_fill_to_hover() {
        let tab = Tab::Notifications;
        let layout = Layout::anchored_tab(1920, 1080, 960.0, BAR_BOTTOM_FALLBACK, tab, &[], 0);
        for (target, bounds) in [
            (ControlTarget::Sidebar(tab), layout.sidebar_button(tab)),
            (
                ControlTarget::Notification(NotificationTarget::Dnd),
                notifications::dnd_bounds(layout, false),
            ),
        ] {
            for focus in [None, Some(target)] {
                for hover in [None, Some(target)] {
                    let scene = compose_tab(
                        View {
                            pointer_hover: hover,
                            keyboard_focus: focus,
                            ..view(&[])
                        },
                        tab,
                        Language::En,
                        None,
                        None,
                        Some(NotificationsView {
                            available: true,
                            dnd_enabled: true,
                            records: &[],
                            images: &[],
                            geometries: &[],
                            scroll_offset: 0.0,
                        }),
                        SidebarIndicators {
                            dnd_enabled: true,
                            unread_count: 1,
                        },
                    );
                    let shape = scene.shapes.iter().find(|s| s.bounds == bounds).unwrap();
                    let expected = if hover.is_some() {
                        COLORS.control.hover
                    } else {
                        COLORS.accent
                    };
                    assert_eq!(shape.fill, expected, "{target:?}");
                    assert_eq!(shape.border.is_some(), focus.is_some());
                    assert!(shape.border.is_none_or(|b| b.color != shape.fill));
                    let icon = scene
                        .icon_glyphs
                        .iter()
                        .find(|g| g.visual_bounds == bounds)
                        .unwrap();
                    assert_eq!(icon.style.color, COLORS.on_accent);
                }
            }
        }
    }

    #[test]
    fn notifications_tab_draws_dnd_clear_and_sidebar_unread_badge() {
        let layout = Layout::anchored_tab(
            1920,
            1080,
            960.0,
            BAR_BOTTOM_FALLBACK,
            Tab::Notifications,
            &[],
            0,
        );
        assert_eq!(layout.panel.height, PANEL_HEIGHT);
        let header = notifications::header_bounds(layout);
        assert_eq!(header, layout.tab_header());
        let vp = notifications::viewport(layout);
        assert_eq!(vp.x, header.x);
        assert_eq!(vp.width, header.width);
        assert_eq!(vp.width, notifications::card_width());
        let dnd_empty = notifications::dnd_bounds(layout, false);
        assert_eq!(dnd_empty.x + dnd_empty.width, header.x + header.width);
        let clear = notifications::clear_bounds(layout);
        let dnd_populated = notifications::dnd_bounds(layout, true);
        assert_eq!(clear.x + clear.width, header.x + header.width);
        assert!(dnd_populated.x + dnd_populated.width < clear.x);
        let scene = compose_tab(
            view(&[]),
            Tab::Notifications,
            Language::Es,
            None,
            None,
            Some(NotificationsView {
                available: true,
                dnd_enabled: true,
                records: &[],
                images: &[],
                geometries: &[],
                scroll_offset: 0.0,
            }),
            SidebarIndicators {
                dnd_enabled: true,
                unread_count: 3,
            },
        );
        assert!(scene.text.iter().any(|run| run.content == "Notificaciones"));
        assert!(scene.text.iter().any(|run| run.content == "No molestar"));
        assert!(
            scene.shapes.iter().any(|shape| {
                shape.bounds
                    == Rect::new(header.x, header.y + header.height + 6.0, header.width, 1.0)
            }),
            "notifications header must draw the same 1px divider as every other tab"
        );
        assert!(
            scene
                .text
                .iter()
                .any(|run| run.content == "Sin notificaciones")
        );
        assert!(
            scene
                .icon_glyphs
                .iter()
                .any(|glyph| glyph.content == notifications::DND_GLYPH)
        );
    }

    #[test]
    fn all_tabs_and_states_keep_exact_fixed_panel_dimensions() {
        let controls = every_control();
        let media = NowPlaying::sample();
        for tab in Tab::ALL {
            let empty = Layout::anchored_tab(1920, 1080, 960.0, BAR_BOTTOM_FALLBACK, tab, &[], 0);
            let full =
                Layout::anchored_tab(1920, 1080, 960.0, BAR_BOTTOM_FALLBACK, tab, &controls, 0);
            let with_media = full.with_media(&controls, 1080, 0, Some(&media));
            assert_eq!(empty.panel.width, PANEL_WIDTH, "{tab:?} empty width");
            assert_eq!(empty.panel.height, PANEL_HEIGHT, "{tab:?} empty height");
            assert_eq!(full.panel.width, PANEL_WIDTH, "{tab:?} full width");
            assert_eq!(full.panel.height, PANEL_HEIGHT, "{tab:?} full height");
            assert_eq!(with_media.panel.width, PANEL_WIDTH, "{tab:?} media width");
            assert_eq!(
                with_media.panel.height, PANEL_HEIGHT,
                "{tab:?} media height"
            );
        }
    }

    #[test]
    fn focused_notification_card_uses_focus_ring_without_pointer_hover() {
        use crate::features::notifications::card::{CardColors, CardRecord, CardZone};
        use crate::features::notifications::model::{NotificationId, Urgency};

        let id = NotificationId::new(11).unwrap();
        let record = CardRecord {
            id,
            app_name: "Chat",
            age: "now",
            app_name_width: 30.0,
            icon_name: "",
            desktop_entry: "",
            image: None,
            summary: "Ping",
            body: "Hello",
            actions: &[],
            action_widths: &[],
            links: &[],
            urgency: Urgency::Normal,
            actionable: false,
            body_lines: 1,
            allows_expansion: true,
            expiry_fraction: None,
            focused: true,
            deletes: true,
            departure: 0.0,
            arrival: 1.0,
            opening: 1.0,
            expanded: false,
        };
        let mut v = view(&[]);
        v.keyboard_focus = Some(ControlTarget::Notification(NotificationTarget::Card(
            id,
            CardZone::Surface,
        )));
        let scene = compose_tab(
            v,
            Tab::Notifications,
            Language::En,
            None,
            None,
            Some(NotificationsView {
                available: true,
                dnd_enabled: false,
                records: &[record],
                images: &[None],
                geometries: &[None],
                scroll_offset: 0.0,
            }),
            SidebarIndicators::default(),
        );
        let card_colors = CardColors::resolve_for(&Theme::DEFAULT.palette, true);
        let card_shape = scene
            .shapes
            .iter()
            .find(|shape| shape.fill == card_colors.card_background)
            .expect("notification card background shape");
        assert_eq!(
            card_shape.border.map(|b| b.color),
            Some(card_colors.focus_ring)
        );
    }

    #[test]
    fn header_hover_only_repaints_enabled_switches_and_preserves_focus() {
        let layout =
            Layout::anchored_tab(1920, 1080, 960.0, BAR_BOTTOM_FALLBACK, Tab::Wifi, &[], 0);
        let target = Some(ControlTarget::TabToggle);
        let draw = |enabled, hover, focus| {
            let header = TabHeader {
                title: "Wi-Fi",
                subtitle: None,
                accessory: HeaderAccessory::Toggle { on: false, enabled },
            };
            let mut scene = OverlayScene::default();
            draw_detail_header(&mut scene, layout, &header, COLORS, hover, focus);
            scene.shapes
        };
        assert_eq!(draw(false, target, target), draw(false, None, None));
        for focus in [None, target] {
            let rest = draw(true, None, focus);
            let lit = draw(true, target, focus);
            let track = rest
                .iter()
                .position(|s| s.bounds == layout.header_toggle())
                .unwrap();
            assert_eq!(lit[track].fill, COLORS.control.hover);
            assert_eq!(lit[track].border, rest[track].border);
            assert_eq!(lit[track].border.is_some(), focus.is_some());
            assert_eq!(lit[track + 1].bounds, rest[track + 1].bounds);
            assert_eq!(lit[track + 1].fill, COLORS.control.hover_ink);
        }
    }

    #[test]
    fn detail_tab_headers_render_toggle_or_reading_and_hit_test_cleanly() {
        let wifi_header = TabHeader {
            title: "Wi-Fi",
            subtitle: Some("wlan0 · 192.168.1.42".into()),
            accessory: HeaderAccessory::Toggle {
                on: true,
                enabled: true,
            },
        };
        let layout =
            Layout::anchored_tab(1920, 1080, 960.0, BAR_BOTTOM_FALLBACK, Tab::Wifi, &[], 0)
                .with_header_toggle(true);
        let toggle = layout.header_toggle();
        assert_eq!(
            layout.target_at(
                toggle.x + toggle.width * 0.5,
                toggle.y + toggle.height * 0.5,
                &[],
            ),
            Some(ControlTarget::TabToggle)
        );
        assert!(layout.targets(&[]).contains(&ControlTarget::TabToggle));

        let scene = compose_tab(
            view(&[]),
            Tab::Wifi,
            Language::Es,
            Some(&wifi_header),
            None,
            None,
            SidebarIndicators::default(),
        );
        assert!(scene.text.iter().any(|run| run.content == "Wi-Fi"));
        assert!(
            scene
                .text
                .iter()
                .any(|run| run.content == "wlan0 · 192.168.1.42")
        );

        let sound_header = TabHeader {
            title: "Sound",
            subtitle: Some("Built-in Speakers".into()),
            accessory: HeaderAccessory::Reading {
                text: "Muted".into(),
                active: false,
            },
        };
        let sound_scene = compose_tab(
            view(&[]),
            Tab::Sound,
            Language::Es,
            Some(&sound_header),
            None,
            None,
            SidebarIndicators::default(),
        );
        assert!(sound_scene.text.iter().any(|run| run.content == "Sonido"));
        assert!(
            sound_scene
                .text
                .iter()
                .any(|run| run.content == "Built-in Speakers")
        );
        assert!(
            sound_scene
                .text
                .iter()
                .any(|run| run.content == "Silenciado")
        );
    }

    fn info() -> Control {
        Control {
            id: ControlId::Adapter(Adapter::Wired),
            section: None,
            glyph: "",
            label: "enp6s0".into(),
            kind: ControlKind::Info {
                detail: Some("192.168.1.12".into()),
                state: "Connected".to_owned(),
                healthy: true,
            },
        }
    }

    #[test]
    fn what_opens_a_list_never_lands_on_the_rows_own_control() {
        // On a card the two are the badge and everything right of it, so they abut and never
        // overlap. Overlapping would make opening a list and toggling a radio the same press.
        let card = [heading(ControlKind::Switch {
            on: true,
            state: "Enabled".into(),
        })];
        let layout = Layout::anchored(600, 600, 300.0, &card, 0);
        let badge = layout.glyph_for(&card, 0);
        let body = layout.card_body(&card, 0);
        let row = layout.row_for(&card, 0);

        assert!(layout.chevron(&card, 0).is_none());
        assert_eq!(body.x, badge.x + badge.width);
        assert!(body.x + body.width <= row.x + row.width);

        // On a row that is not a card the arrow keeps the right edge, clear of the row's control.
        let list = [Control {
            id: ControlId::BluetoothDevices,
            ..heading(ControlKind::Info {
                detail: None,
                state: "on".to_owned(),
                healthy: true,
            })
        }];
        let layout = Layout::anchored(600, 600, 300.0, &list, 0);
        let chevron = layout.chevron(&list, 0).expect("a plain heading has one");
        let row = layout.row_for(&list, 0);
        assert!(chevron.x + chevron.width <= row.x + row.width);
    }

    #[test]
    fn a_slider_that_heads_a_list_gives_up_track_rather_than_width() {
        // A panel whose rows were two widths depending on whether they hid something would read
        // as two panels.
        let plain = [Control {
            section: None,
            ..heading(ControlKind::Slider {
                value: 50,
                muted: false,
                app: None,
            })
        }];
        let heads = [heading(ControlKind::Slider {
            value: 50,
            muted: false,
            app: None,
        })];
        let layout = Layout::anchored(600, 600, 300.0, &plain, 0);

        assert_eq!(
            layout.row_for(&plain, 0).width,
            layout.row_for(&heads, 0).width
        );
        assert!(layout.track(&heads, 0).width < layout.track(&plain, 0).width);
    }

    #[test]
    fn pressing_what_opens_a_list_resolves_to_it_and_not_the_row() {
        let card = [heading(ControlKind::Switch {
            on: true,
            state: "Enabled".into(),
        })];
        let layout = Layout::anchored(600, 600, 300.0, &card, 0);
        let body = layout.card_body(&card, 0);

        assert_eq!(
            layout.target_at(body.x + body.width * 0.5, body.y + body.height * 0.5, &card),
            Some(ControlTarget::Chevron(0))
        );
    }

    #[test]
    fn a_row_that_heads_nothing_has_no_control_to_open_it() {
        let controls = [Control {
            section: None,
            ..heading(ControlKind::Switch {
                on: true,
                state: "Enabled".into(),
            })
        }];
        let layout = Layout::anchored(600, 600, 300.0, &controls, 0);

        assert!(layout.chevron(&controls, 0).is_none());
    }

    /// A quick level, built by id rather than by kind: [`is_quick`] is a fact about which control
    /// this is, and a slider on any other row is a plated one.
    fn quick_level(value: u8) -> [Control; 1] {
        [Control {
            id: ControlId::OutputVolume,
            section: None,
            glyph: "\u{f028}",
            label: "Output volume".into(),
            kind: ControlKind::Slider {
                value,
                muted: false,
                app: None,
            },
        }]
    }

    #[test]
    fn a_quick_level_keeps_the_reports_air_at_both_of_its_ends() {
        let quick = quick_level(50);
        let layout = Layout::anchored(1920, 1080, 960.0, &quick, 0);
        let row = layout.row_for(&quick, 0);
        let mark = layout.glyph_for(&quick, 0);
        let track = layout.track(&quick, 0);

        // Plateless at both ends, exactly as an adapter report is: with no plate to stand its
        // contents off the panel, the row's own inset is the whole of what does it.
        assert_eq!(mark.x, row.x + REPORT_INSET);
        assert_eq!(track.x + track.width, row.x + row.width - REPORT_INSET);
        // Wider air did not put the track under the mark: the track is measured from the mark,
        // so it clears it by the same gap whatever inset the row keeps.
        assert!(track.x >= mark.x + mark.width);
        assert!(track.width > 0.0);

        // One row family widened, not the shared inset. The plated rows keep what they had.
        assert_eq!(TRACK_INSET, Theme::DEFAULT.metrics.space.lg);
        assert_eq!(REPORT_INSET, Theme::DEFAULT.metrics.space.xxl);
        let plated = [Control {
            id: ControlId::Stream(7),
            ..quick_level(50)[0].clone()
        }];
        let plated_layout = Layout::anchored(1920, 1080, 960.0, &plated, 0);
        let plated_row = plated_layout.row_for(&plated, 0);
        assert_eq!(plated_layout.glyph_for(&plated, 0).x, plated_row.x + 6.0);
    }

    #[test]
    fn a_quick_drag_reads_the_track_it_was_drawn_on() {
        let quick = quick_level(50);
        let layout = Layout::anchored(1920, 1080, 960.0, &quick, 0);
        let row = layout.row_for(&quick, 0);
        let mark = layout.glyph_for(&quick, 0);
        let track = layout.track(&quick, 0);

        // The press map spans exactly the rectangle the track is drawn as. Written against the
        // row's own inset rather than against `track()`, so a track that moved without its hit
        // map — or a hit map that moved without the track — cannot satisfy both halves.
        assert_eq!(
            layout.percent_at(&quick, 0, mark.x + mark.width + TRACK_INSET * 0.5),
            0
        );
        assert_eq!(
            layout.percent_at(&quick, 0, row.x + row.width - REPORT_INSET),
            100
        );
        // The old, narrower end is now short of the track, where a press reads as nothing rather
        // than as some level the pointer is not actually over.
        assert!(layout.percent_at(&quick, 0, row.x + row.width - TRACK_INSET) == 100);
        assert!(track.x > row.x + TRACK_INSET);

        // And every position between the ends resolves to the fraction it stands at, so a drag
        // sets the value its own handle is being dragged to.
        for percent in [0_u8, 25, 50, 75, 100] {
            let x = track.x + track.width * f32::from(percent) / 100.0;
            assert_eq!(layout.percent_at(&quick, 0, x), percent);
            // What that value then draws stays on the track it was read from.
            let handle = layout.handle(&quick, 0, percent);
            assert!(handle.x >= track.x);
            assert!(handle.x + handle.width <= track.x + track.width);
        }
    }

    fn heading(kind: ControlKind) -> Control {
        Control {
            id: ControlId::Wireless,
            section: Some(Section::Wifi),
            glyph: "",
            label: "Wireless".into(),
            kind,
        }
    }

    #[test]
    fn output_level_is_a_full_width_quick_slider_row() {
        let controls = [Control {
            id: ControlId::OutputLevel,
            section: None,
            glyph: "\u{f028}",
            label: "Output level".into(),
            kind: ControlKind::Slider {
                value: 50,
                muted: false,
                app: None,
            },
        }];
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let row = layout.row_for(&controls, 0);
        let track = layout.track(&controls, 0);
        let handle = layout.handle(&controls, 0, 50);
        let scene = compose(view(&controls));
        let colors = Colors::resolve(&Theme::DEFAULT.palette);

        assert_eq!(row.width, layout.content_pane().width - PANEL_PADDING * 2.0);
        assert_eq!(track.x + track.width, row.x + row.width - REPORT_INSET);
        assert!(scene.shapes.iter().any(|shape| shape.bounds == handle));
        assert!(!scene.text.iter().any(|run| run.content == "50%"));
        assert!(
            !scene
                .shapes
                .iter()
                .any(|shape| { shape.bounds == row && shape.fill == colors.row })
        );
    }

    #[test]
    fn output_device_entries_draw_audio_identity_and_state() {
        let controls = vec![Control {
            id: ControlId::OutputDevice,
            section: None,
            glyph: "\u{f028}",
            label: "Devices".into(),
            kind: ControlKind::Devices {
                options: vec![
                    DeviceOption {
                        name: "sink-active".into(),
                        description: "Speakers".into(),
                        meta: Some("Active".into()),
                        is_default: true,
                        removable: false,
                        action: RowAction::Pick,
                        glyph: Some("\u{f028}"),
                        locked: false,
                    },
                    DeviceOption {
                        name: "sink-idle".into(),
                        description: "Headphones".into(),
                        meta: Some("Idle".into()),
                        is_default: false,
                        removable: false,
                        action: RowAction::Pick,
                        glyph: Some("\u{f028}"),
                        locked: false,
                    },
                ],
            },
        }];
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let scene = compose(view(&controls));
        let colors = Colors::resolve(&Theme::DEFAULT.palette);
        let icon_width = QUICK_ICON_WIDTH + TRACK_INSET;

        for (option, (name, meta, is_default)) in
            [("Speakers", "Active", true), ("Headphones", "Idle", false)]
                .into_iter()
                .enumerate()
        {
            let entry = layout.device(&controls, 0, option);
            let identity_x = entry.x + TRACK_INSET + icon_width;
            let icon = scene
                .text
                .iter()
                .filter(|run| run.content == controls[0].glyph)
                .nth(option)
                .expect("audio control glyph is drawn inside the entry");
            let identity = scene
                .text
                .iter()
                .find(|run| run.content == name)
                .expect("device identity is drawn");
            let metadata = scene
                .text
                .iter()
                .filter(|run| run.content == meta && run.baseline.1 > identity.baseline.1)
                .max_by(|left, right| left.baseline.1.total_cmp(&right.baseline.1))
                .expect("device metadata is drawn");
            let action = scene
                .text
                .iter()
                .find(|run| run.content == if is_default { "Active" } else { "Use" })
                .expect("device action state is drawn");

            assert_eq!(identity.baseline.0, identity_x);
            assert!(identity.baseline.1 < metadata.baseline.1);
            assert!(action.baseline.0 > identity.baseline.0);
            let word = layout
                .device_word(&controls, 0, option)
                .expect("a device entry offers a trailing word");
            assert!(action.baseline.0 >= ACTION_PILL.label_box(word).x);
            assert!(icon.baseline.0 >= entry.x + TRACK_INSET);
            assert_eq!(
                icon.style.color,
                if is_default {
                    colors.accent
                } else {
                    colors.text
                }
            );
            assert_eq!(
                identity.style.color,
                if is_default {
                    colors.accent
                } else {
                    colors.text
                }
            );
            assert_eq!(
                metadata.style.color,
                if is_default {
                    colors.accent
                } else {
                    colors.text_muted
                }
            );
        }
    }

    #[test]
    fn a_device_list_draws_only_its_entries() {
        let controls = [Control {
            id: ControlId::WiredProfiles,
            section: None,
            glyph: "\u{f0200}",
            label: "Wired profile".into(),
            kind: ControlKind::Devices {
                options: vec![DeviceOption {
                    name: "/profile/wired".into(),
                    description: "Wired connection".into(),
                    meta: Some("Active".into()),
                    is_default: true,
                    removable: false,
                    action: RowAction::Switch,
                    glyph: None,
                    locked: false,
                }],
            },
        }];
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let parent = layout.row_for(&controls, 0);
        let entry = layout.device(&controls, 0, 0);
        let action = layout
            .device_action(&controls, 0, 0)
            .expect("the Disable action has a button");
        let colors = Colors::resolve(&Theme::DEFAULT.palette);
        let scene = compose(view(&controls));
        let words = scene
            .text
            .iter()
            .map(|text| text.content.as_str())
            .collect::<Vec<_>>();

        assert!(!words.contains(&"Wired profile"));
        assert!(!words.contains(&"\u{f0200}"));
        assert!(words.contains(&"Wired connection"));
        assert!(words.contains(&"Active"));
        assert!(words.contains(&"Disable"));
        assert!(!scene.shapes.iter().any(|shape| shape.bounds == parent));
        assert!(scene.shapes.iter().any(|shape| shape.bounds == entry));
        assert!(
            scene
                .shapes
                .iter()
                .any(|shape| shape.bounds == action && shape.fill == colors.panel)
        );
    }

    fn remembered() -> Vec<Control> {
        vec![Control {
            id: ControlId::BluetoothDevices,
            section: None,
            glyph: "",
            label: "Devices".into(),
            kind: ControlKind::Devices {
                options: vec![
                    DeviceOption {
                        name: "/dev/known".into(),
                        description: "Headphones".into(),
                        meta: Some("Paired · Disconnected".into()),
                        is_default: false,
                        removable: true,
                        action: RowAction::Link { pair: false },
                        glyph: None,
                        locked: false,
                    },
                    DeviceOption {
                        name: "/dev/stranger".into(),
                        description: "Somebody's phone".into(),
                        meta: Some("Available".into()),
                        is_default: false,
                        removable: false,
                        action: RowAction::Link { pair: true },
                        glyph: None,
                        locked: false,
                    },
                ],
            },
        }]
    }

    #[test]
    fn the_control_that_forgets_a_device_stays_inside_its_own_entry() {
        let controls = remembered();
        let layout = Layout::anchored(600, 600, 300.0, &controls, 0);
        let entry = layout.device(&controls, 0, 0);
        let remove = layout
            .remove(&controls, 0, 0)
            .expect("a remembered device offers one");

        assert!(remove.x >= entry.x);
        assert!(remove.x + remove.width <= entry.x + entry.width);
        assert!(remove.y >= entry.y);
        assert!(remove.y + remove.height <= entry.y + entry.height);
    }

    #[test]
    fn forgetting_wins_over_using_where_the_two_overlap() {
        // One deletes a pairing and the other connects. The smaller control has to win, or a
        // press aimed at it lands on the row underneath.
        let controls = remembered();
        let layout = Layout::anchored(600, 600, 300.0, &controls, 0);
        let remove = layout
            .remove(&controls, 0, 0)
            .expect("a remembered device offers one");

        assert_eq!(
            layout.target_at(
                remove.x + remove.width * 0.5,
                remove.y + remove.height * 0.5,
                &controls
            ),
            Some(ControlTarget::Remove { row: 0, option: 0 })
        );
    }

    #[test]
    fn an_entry_body_is_pointer_only_and_its_action_wins() {
        let controls = remembered();
        let layout = Layout::anchored(600, 600, 300.0, &controls, 0);
        let entry = layout.device(&controls, 0, 1);
        let action = layout
            .device_action(&controls, 0, 1)
            .expect("the entry has a primary action");

        assert_eq!(action.x + action.width, entry.x + entry.width - TRACK_INSET);
        assert!(layout.remove(&controls, 0, 1).is_none());
        assert_eq!(
            layout.target_at(
                action.x + action.width * 0.5,
                action.y + action.height * 0.5,
                &controls
            ),
            Some(ControlTarget::Option { row: 0, option: 1 })
        );
        assert_eq!(
            layout.target_at(entry.x + 4.0, entry.y + entry.height * 0.5, &controls),
            Some(ControlTarget::Entry { row: 0, option: 1 })
        );
        assert!(
            !layout
                .targets(&controls)
                .contains(&ControlTarget::Entry { row: 0, option: 1 })
        );
    }

    /// Two controls on one entry answer a press the same way, or one of them is hidden.
    #[test]
    fn forget_stands_on_the_same_pill_the_rows_own_action_does() {
        let controls = [wifi_control(vec![DeviceOption {
            name: "Home Network".into(),
            description: "Home Network".into(),
            meta: None,
            is_default: false,
            removable: true,
            action: RowAction::Pick,
            glyph: None,
            locked: false,
        }])];
        let colors = Colors::resolve(&Theme::DEFAULT.palette);
        let layout = Layout::anchored(1920, 1080, 960.0, &controls[..], 0);
        let action = layout
            .device_action(&controls[..], 0, 0)
            .expect("the row offers its own action");
        let remove = layout
            .remove(&controls[..], 0, 0)
            .expect("and a removable entry offers Forget");
        let filled = |hover: Option<ControlTarget>, bounds: Rect| {
            let mut panel = view(&controls[..]);
            panel.pointer_hover = hover;
            compose(panel)
                .shapes
                .iter()
                .find(|shape| shape.bounds == bounds)
                .map(|shape| shape.fill)
        };

        // At rest both stand on the panel's own tone. Neither arrives with the pointer.
        assert_eq!(filled(None, action), Some(colors.panel));
        assert_eq!(
            filled(None, remove),
            Some(colors.panel),
            "Forget had no surface until it was pointed at"
        );
        // And each takes the hover tone when it is the one being pointed at.
        assert_eq!(
            filled(Some(ControlTarget::Remove { row: 0, option: 0 }), remove),
            Some(colors.control.hover)
        );
    }

    #[test]
    fn wifi_row_reports_please_wait_and_rejects_second_press() {
        let controls = [wifi_control(vec![DeviceOption {
            name: "Home Network".into(),
            description: "Home Network".into(),
            meta: Some("Connecting".into()),
            is_default: false,
            removable: true,
            action: RowAction::Busy,
            glyph: None,
            locked: false,
        }])];
        let layout = Layout::anchored(600, 600, 300.0, &controls[..], 0);
        let mut panel = view(&controls[..]);
        panel.width = 600;
        panel.height = 600;
        let scene = compose(panel);
        let waiting = scene
            .text
            .iter()
            .find(|text| text.content == "Please wait…")
            .expect("busy wifi rows explain that a connection is in progress");
        assert_eq!(
            waiting.style.color,
            Colors::resolve(&Theme::DEFAULT.palette).text_muted
        );
        assert!(controls[0].press_intent(Some(0)).is_none());

        let primary = layout.device_action(&controls[..], 0, 0);
        assert!(primary.is_none());
        let would_be_primary = layout
            .device_word(&controls[..], 0, 0)
            .expect("the word is still drawn, it just refuses the press");
        assert_ne!(
            layout.target_at(
                would_be_primary.x + would_be_primary.width * 0.5,
                would_be_primary.y + would_be_primary.height * 0.5,
                &controls
            ),
            Some(ControlTarget::Option { row: 0, option: 0 })
        );

        let remove = layout
            .remove(&controls[..], 0, 0)
            .expect("Forget remains visible");
        assert_eq!(
            layout.target_at(
                remove.x + remove.width * 0.5,
                remove.y + remove.height * 0.5,
                &controls
            ),
            Some(ControlTarget::Remove { row: 0, option: 0 })
        );
    }

    #[test]
    fn primary_and_forget_buttons_are_separate_targets() {
        let controls = remembered();
        let layout = Layout::anchored(600, 600, 300.0, &controls, 0);
        let entry = layout.device(&controls, 0, 0);
        let remove = layout
            .remove(&controls, 0, 0)
            .expect("a remembered device offers Forget");
        let primary = layout
            .device_action(&controls, 0, 0)
            .expect("a remembered device offers a primary action");

        // Two pills side by side, parted by the one gap the shell keeps between any two of them,
        // and never overlapping: a press has to reach exactly one of them.
        assert_eq!(primary.x + primary.width + pill::GAP, remove.x);
        assert_eq!(primary.height, remove.height);
        assert_eq!(primary.y, remove.y);
        assert_eq!(
            layout.target_at(
                primary.x + primary.width * 0.5,
                primary.y + primary.height * 0.5,
                &controls
            ),
            Some(ControlTarget::Option { row: 0, option: 0 })
        );
        assert_eq!(
            layout.target_at(
                remove.x + remove.width * 0.5,
                remove.y + remove.height * 0.5,
                &controls
            ),
            Some(ControlTarget::Remove { row: 0, option: 0 })
        );
        assert_eq!(
            layout.target_at(entry.x + 4.0, entry.y + entry.height * 0.5, &controls),
            Some(ControlTarget::Entry { row: 0, option: 0 })
        );
    }

    #[test]
    fn a_long_trailing_word_is_drawn_at_its_own_width_and_not_clipped_to_a_fixed_one() {
        // The fault the user saw. Every word used to be given one 64px box: "Connect" fitted and
        // "Disconnect" — half again as long at the same size — was ellipsized inside it, against the
        // pill's own edge, with no padding left anywhere.
        let mut connected = wifi_option("Home Network");
        connected.is_default = true;
        let controls = [wifi_control(vec![connected, wifi_option("Café")])];
        let layout = Layout::anchored(600, 600, 300.0, &controls[..], 0);
        let scene = compose(view(&controls[..]));

        let long = layout
            .device_word(&controls[..], 0, 0)
            .expect("the connected network offers a word");
        let short = layout
            .device_word(&controls[..], 0, 1)
            .expect("the other offers one too");

        assert!(long.width > short.width, "one width for every word again");
        assert_eq!(long.width, ACTION_PILL.budgeted("Disconnect"));
        assert_eq!(short.width, ACTION_PILL.budgeted("Connect"));
        for (word, bounds) in [("Disconnect", long), ("Connect", short)] {
            let run = scene
                .text
                .iter()
                .find(|run| run.content == word)
                .unwrap_or_else(|| panic!("{word} is drawn"));
            let room = run
                .constraint
                .expect("a trailing word is constrained")
                .maximum_width;
            // Wide enough for the whole word at the budget it was measured with, so nothing is cut.
            assert!(room >= word.chars().count() as f32 * pill::CHAR_BUDGET);
            assert_eq!(bounds.width, ACTION_PILL.around(room));
        }
    }

    #[test]
    fn a_device_pill_keeps_its_padding_whether_its_word_fits_or_is_cut_short() {
        // The padding is a property of the pill, not something a short word gets for free by being
        // centered: laid out to the whole pill, a word that has to be cut ends on the pill's edge.
        let controls = remembered();
        let layout = Layout::anchored(600, 600, 300.0, &controls, 0);
        let entry = layout.device(&controls, 0, 0);
        let word = layout
            .device_word(&controls, 0, 0)
            .expect("a remembered device offers a word");
        let remove = layout
            .remove(&controls, 0, 0)
            .expect("and offers to be forgotten");

        for pill_bounds in [word, remove] {
            let label = ACTION_PILL.label_box(pill_bounds);
            assert_eq!(label.x - pill_bounds.x, pill::PADDING * 0.5);
            assert_eq!(
                (pill_bounds.x + pill_bounds.width) - (label.x + label.width),
                pill::PADDING * 0.5
            );
            assert!(label.width < pill_bounds.width);
            // Both pills stand at one height, centered in the entry rather than each on its own
            // measure: two neighbouring targets at different heights read as two accidents.
            assert_eq!(pill_bounds.height, ACTION_HEIGHT);
            assert_eq!(
                pill_bounds.y,
                entry.y + (entry.height - ACTION_HEIGHT) * 0.5
            );
        }
        // Squeezed past its own padding, the box reports no room rather than a negative width — the
        // rule is the shared one, so this holds wherever a pill is narrower than what it holds.
        assert_eq!(
            ACTION_PILL
                .label_box(Rect::new(word.x, word.y, 4.0, ACTION_HEIGHT))
                .width,
            0.0
        );
    }

    #[test]
    fn a_device_pill_is_pressed_exactly_where_it_is_painted() {
        // A target that is not the shape under it answers presses beside itself and refuses ones on
        // its own edge, and neither is visible until somebody misses.
        let controls = remembered();
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let scene = compose(View {
            pointer_hover: Some(ControlTarget::Option { row: 0, option: 0 }),
            ..view(&controls)
        });
        let action = layout
            .device_action(&controls, 0, 0)
            .expect("a remembered device offers a primary action");

        let painted = scene
            .shapes
            .iter()
            .find(|shape| shape.bounds == action)
            .expect("the pill under the pointer is painted at its own bounds");
        assert_eq!(painted.radii, CornerRadii::all(ACTION_HEIGHT * 0.5));
        assert_eq!(
            layout.target_at(action.x + 0.5, action.y + 0.5, &controls),
            Some(ControlTarget::Option { row: 0, option: 0 })
        );
        assert_ne!(
            layout.target_at(action.x - 1.0, action.y + action.height * 0.5, &controls),
            Some(ControlTarget::Option { row: 0, option: 0 })
        );
    }

    #[test]
    fn the_panels_pills_are_the_shells_pill_and_not_a_copy_of_it() {
        // Height, radius and padding all come from the shared definition, so a device row cannot
        // drift away from the question it opens or from a notification card's commands.
        const {
            assert!(ACTION_PILL.height == pill::HEIGHT);
            assert!(ACTION_PILL.padding == pill::PADDING);
            assert!(ACTION_HEIGHT == ACTION_PILL.height);
        }
        let bounds = Rect::new(0.0, 0.0, ACTION_PILL.around(40.0), ACTION_HEIGHT);
        assert_eq!(
            pill::capsule(bounds, COLORS.panel).radii,
            CornerRadii::all(ACTION_HEIGHT * 0.5)
        );
        assert_eq!(ACTION_PILL.label_box(bounds).width, 40.0);
    }

    #[test]
    fn active_is_a_quiet_state_and_not_an_action() {
        let controls = [Control {
            id: ControlId::OutputDevice,
            section: None,
            glyph: "",
            label: "Devices".into(),
            kind: ControlKind::Devices {
                options: vec![DeviceOption {
                    name: "sink".into(),
                    description: "Speakers".into(),
                    meta: Some("Active".into()),
                    is_default: true,
                    removable: false,
                    action: RowAction::Pick,
                    glyph: None,
                    locked: false,
                }],
            },
        }];
        let layout = Layout::anchored(600, 600, 300.0, &controls, 0);
        let word = layout
            .device_word(&controls, 0, 0)
            .expect("the state word is still laid out");

        assert!(
            !layout
                .targets(&controls)
                .contains(&ControlTarget::Option { row: 0, option: 0 })
        );
        assert_eq!(
            layout.target_at(
                word.x + word.width * 0.5,
                word.y + word.height * 0.5,
                &controls
            ),
            Some(ControlTarget::Entry { row: 0, option: 0 })
        );
    }

    #[test]
    fn hovering_an_entry_body_draws_its_border_without_button_hover() {
        let controls = remembered();
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let entry = layout.device(&controls, 0, 1);
        let action = layout
            .device_action(&controls, 0, 1)
            .expect("the entry has a primary action");
        let colors = Colors::resolve(&Theme::DEFAULT.palette);
        let scene = compose(View {
            pointer_hover: Some(ControlTarget::Entry { row: 0, option: 1 }),
            ..view(&controls)
        });

        assert!(scene.shapes.iter().any(|shape| {
            shape.bounds == entry
                && shape
                    .border
                    .is_some_and(|border| border.color == colors.control.hover)
        }));
        assert!(
            scene
                .shapes
                .iter()
                .any(|shape| shape.bounds == action && shape.fill == colors.panel)
        );
    }

    #[test]
    fn hovering_entry_actions_draws_the_button_hover_and_card_border() {
        let controls = remembered();
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let colors = Colors::resolve(&Theme::DEFAULT.palette);
        let primary = layout
            .device_action(&controls, 0, 1)
            .expect("the entry has a primary action");
        let remove = layout
            .remove(&controls, 0, 0)
            .expect("the entry has a remove action");

        for (target, option, button) in [
            (ControlTarget::Option { row: 0, option: 1 }, 1, primary),
            (ControlTarget::Remove { row: 0, option: 0 }, 0, remove),
        ] {
            let entry = layout.device(&controls, 0, option);
            let scene = compose(View {
                pointer_hover: Some(target),
                ..view(&controls)
            });

            assert!(scene.shapes.iter().any(|shape| {
                shape.bounds == entry
                    && shape
                        .border
                        .is_some_and(|border| border.color == colors.control.hover)
            }));
            assert!(
                scene
                    .shapes
                    .iter()
                    .any(|shape| shape.bounds == button && shape.fill == colors.control.hover)
            );
        }
    }

    #[test]
    fn expanded_audio_layout_fits_and_draws_three_devices() {
        let compact =
            |id: ControlId, glyph: &'static str, label: &'static str, kind: ControlKind| Control {
                id,
                section: None,
                glyph,
                label: label.into(),
                kind,
            };
        let devices = (0..3)
            .map(|index| DeviceOption {
                name: format!("sink-{index}"),
                description: ["Built-in Speakers", "USB Headset", "HDMI Monitor"][index].to_owned(),
                meta: Some(
                    if index == 0 {
                        "Active output"
                    } else {
                        "Available"
                    }
                    .into(),
                ),
                is_default: index == 0,
                removable: false,
                action: RowAction::Pick,
                glyph: Some("\u{f04c3}"),
                locked: false,
            })
            .collect();
        let controls = vec![
            heading_control("Output volume"),
            compact(
                ControlId::OutputLevel,
                "\u{f028}",
                "Output volume",
                ControlKind::Slider {
                    value: 50,
                    muted: false,
                    app: None,
                },
            ),
            heading_control("Output devices"),
            Control {
                id: ControlId::OutputDevice,
                section: None,
                glyph: "\u{f04c3}",
                label: "Output devices".into(),
                kind: ControlKind::Devices { options: devices },
            },
        ];
        assert_eq!(HEADING_HEIGHT, 18.0);
        let layout = Layout::anchored_tab(
            1920,
            1080,
            960.0,
            BAR_BOTTOM_FALLBACK,
            Tab::Sound,
            &controls,
            0,
        );
        let device_row = controls
            .iter()
            .position(|control| control.id == ControlId::OutputDevice)
            .unwrap();
        let scene = compose_tab(
            View {
                controls: &controls,
                ..view(&controls)
            },
            Tab::Sound,
            Language::En,
            None,
            None,
            None,
            SidebarIndicators::default(),
        );
        let all_text: Vec<&OverlayText> = scene
            .text
            .iter()
            .chain(scene.confined_text.iter().map(|(_, run)| run))
            .collect();
        for name in ["Built-in Speakers", "USB Headset", "HDMI Monitor"] {
            assert!(all_text.iter().any(|text| text.content == name));
        }
        assert!(
            all_text
                .iter()
                .filter(|text| text.content == "\u{f04c3}")
                .count()
                >= 3
        );
        assert_eq!(layout.row_height(&controls, device_row), 156.0);
        let first = layout.device(&controls, device_row, 0);
        let row = layout.row_for(&controls, device_row);
        assert_eq!((first.x, first.y, first.width), (row.x, row.y, row.width));
        assert_eq!(
            layout.device(&controls, device_row, 1).y - first.y - first.height,
            6.0
        );
        let glyph = all_text
            .iter()
            .find(|text| text.content == "\u{f04c3}" && text.style.size == AUDIO_DEVICE_GLYPH_SIZE)
            .expect("audio entry glyph");
        assert_eq!(glyph.style.size, AUDIO_DEVICE_GLYPH_SIZE);
    }

    #[test]
    fn wifi_scan_action_shares_the_available_networks_heading() {
        let controls = vec![Control {
            id: ControlId::WifiScan,
            section: None,
            glyph: "\u{f0453}",
            label: "Available networks".into(),
            kind: ControlKind::Scan { busy: false },
        }];
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let row = layout.row_for(&controls, 0);
        let action = wifi_scan_action(row);
        assert_eq!(action.width, CONTROL_SIZE);
        // It fits. On the plain heading's height it stood three pixels over the row at each end,
        // and what clipped those was the section it lives in — so the circle a pointer brought
        // with it arrived cut off top and bottom.
        assert!(
            action.y >= row.y && action.y + action.height <= row.y + row.height,
            "the control hangs {:.1} over the top and {:.1} under the bottom",
            row.y - action.y,
            (action.y + action.height) - (row.y + row.height)
        );
        // And held off the side by what every other trailing control is held off by.
        assert_eq!(row.x + row.width - (action.x + action.width), TRACK_INSET);
        let scene = compose(view(&controls));
        assert!(
            scene
                .text
                .iter()
                .any(|text| text.content == "Available networks")
        );
        assert!(scene.text.iter().any(|text| text.content == "\u{f0453}"));
    }

    #[test]
    fn a_spinning_wifi_scan_still_answers_the_pointer() {
        let controls = vec![Control {
            id: ControlId::WifiScan,
            section: None,
            glyph: "\u{f110}",
            label: "Available networks".into(),
            kind: ControlKind::Scan { busy: true },
        }];
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let action = wifi_scan_action(layout.row_for(&controls, 0));
        // It used to answer nothing for the second and a half its mark was turning, which is a
        // control that looks broken exactly while it is working.
        assert!(layout.targets(&controls).contains(&ControlTarget::Glyph(0)));
        assert_eq!(
            layout.target_at(
                action.x + action.width / 2.0,
                action.y + action.height / 2.0,
                &controls
            ),
            Some(ControlTarget::Glyph(0))
        );
        let glyphs = compose(view(&controls)).rotated_icon_glyphs;
        assert_eq!(glyphs.len(), 1);
        assert_eq!(glyphs[0].glyph.content, "\u{f110}");
    }

    /// A row's two ends are the same size, because a reader takes them in together.
    #[test]
    fn an_applications_mute_matches_the_picture_at_the_other_end_of_its_row() {
        let controls = vec![app_row("mpv", 60, false, model::AppStream::default())];
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let picture = layout.glyph_for(&controls, 0);
        let mute = layout.mute(&controls, 0).expect("the row carries one");

        assert_eq!(mute.width, picture.width, "the two ends disagree");
        assert_eq!(mute.height, picture.height);
        // Bigger than the shell's standalone control, which is what it used to be — and which is
        // still right where one stands alone with nothing beside it to be measured against.
        assert!(mute.width > control::SIZE);
        assert_eq!(
            wifi_scan_action(layout.row_for(&controls, 0)).width,
            control::SIZE,
            "a control standing on its own did not grow with it"
        );
        // And the mark grew with the circle rather than being left behind in it, at the
        // proportion a mark keeps on its surface everywhere in this shell.
        const {
            assert!(MUTE_GLYPH_SIZE > control::GLYPH_SIZE);
            assert!(MUTE_GLYPH_SIZE / MUTE_SIZE == control::GLYPH_SIZE / control::SIZE);
        }
    }

    /// An application's mute sits on the same ground a card's badge does.
    #[test]
    fn an_applications_mute_is_a_hole_in_its_row_and_not_a_chip_on_it() {
        let controls = vec![app_row("mpv", 60, false, model::AppStream::default())];
        let colors = Colors::resolve(&Theme::DEFAULT.palette);
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let mute = layout
            .mute(&controls, 0)
            .expect("an application's level carries one");
        let filled = |hover: Option<ControlTarget>| {
            let mut panel = view(&controls);
            panel.pointer_hover = hover;
            compose(panel)
                .shapes
                .iter()
                .find(|shape| shape.bounds == mute)
                .map(|shape| shape.fill)
        };

        assert_eq!(
            filled(None),
            Some(colors.panel),
            "it used to stand proud of every badge above it, on the raised surface"
        );
        assert_ne!(filled(None), Some(colors.control.background));
        assert_eq!(
            filled(Some(ControlTarget::Mute(0))),
            Some(colors.control.hover)
        );
    }

    /// A knob answers the pointer the way every other control on this panel does.
    #[test]
    fn a_levels_knob_takes_the_hover_tone_and_never_the_text_one() {
        for controls in [
            vec![quick_row(60)],
            vec![app_row("mpv", 60, false, model::AppStream::default())],
        ] {
            let colors = Colors::resolve(&Theme::DEFAULT.palette);
            let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
            let knob = layout.handle(&controls, 0, 60);
            let knob_fill = |hover| {
                let mut view = view(&controls);
                view.pointer_hover = hover;
                compose(view)
                    .shapes
                    .iter()
                    .find(|shape| shape.bounds == knob)
                    .map(|shape| shape.fill)
            };

            assert_eq!(
                knob_fill(None),
                Some(colors.panel),
                "at rest it is the panel's own ground, not the tone words are written in"
            );
            assert_eq!(
                knob_fill(Some(ControlTarget::Track(0))),
                Some(colors.control.hover),
                "and under the pointer it is the hover tone the rest of the panel uses"
            );
            assert_ne!(knob_fill(None), Some(colors.text));
        }
    }

    /// Every control a row carries centers against that row, whatever height it stands.
    #[test]
    fn a_rows_controls_center_against_the_row_and_not_against_a_usual_height() {
        // A section headed by something taller than a card. No panel builds one today — the five
        // section heads are all cards — which is exactly why the two that measured off the
        // constant went unnoticed.
        let controls = vec![Control {
            id: ControlId::WifiNetworks,
            section: Some(Section::Wifi),
            glyph: "x",
            label: "tall".into(),
            kind: ControlKind::Info {
                detail: None,
                state: String::new(),
                healthy: true,
            },
        }];
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let row = layout.row_for(&controls, 0);
        assert_ne!(
            row.height, ROW_HEIGHT,
            "the point of this row is that it is not the usual one"
        );
        let center = row.y + row.height * 0.5;
        let off = |r: Rect| (r.y + r.height * 0.5) - center;

        let chevron = layout.chevron(&controls, 0).expect("a section head opens");
        assert!(
            off(chevron).abs() < 0.5,
            "the chevron sits {:+.1} off the middle of its row",
            off(chevron)
        );
        assert!(off(layout.switch(&controls, 0)).abs() < 0.5);
        assert!(off(layout.glyph_for(&controls, 0)).abs() < 0.5);
    }

    /// The scan control as one row, hovered or not.
    fn scan_control(controls: &[Control], hover: Option<ControlTarget>) -> OverlayScene {
        let mut view = view(controls);
        view.pointer_hover = hover;
        compose(view)
    }

    #[test]
    fn the_scan_control_stands_on_the_panels_ground_before_it_is_pointed_at() {
        let controls = vec![Control {
            id: ControlId::WifiScan,
            section: None,
            glyph: "\u{f0453}",
            label: "Available networks".into(),
            kind: ControlKind::Scan { busy: false },
        }];
        let layout = Layout::anchored(1920, 1080, 960.0, &controls, 0);
        let action = wifi_scan_action(layout.row_for(&controls, 0));
        let pill = |hover| {
            scan_control(&controls, hover)
                .shapes
                .into_iter()
                .find(|shape| shape.bounds == action)
        };
        let mark = |hover| {
            scan_control(&controls, hover)
                .text
                .into_iter()
                .find(|text| text.content == "\u{f0453}")
                .expect("the scan mark")
                .style
        };

        // The panel's own ground behind the mark at rest, which is where every badge and every
        // mute in this panel stands. Nothing stood there before, so the one control on that
        // heading did not say it could be pressed until the pointer was already on it.
        let resting = pill(None).expect("a control says it can be pressed before it is");
        assert_eq!(resting.fill, COLORS.panel);
        assert_eq!(resting.radii, CornerRadii::all(action.width * 0.5));
        assert_eq!(mark(None).color, COLORS.text_muted);

        // Under the pointer it takes the shell's one control pair — a circle whatever it
        // measures, because the radius is half its width.
        let hovered = pill(Some(ControlTarget::Glyph(0))).expect("a pointed-at control fills");
        assert_eq!(hovered.radii, CornerRadii::all(action.width * 0.5));
        assert_eq!(hovered.fill, COLORS.control.hover);
        // The hover accent's own foreground, so the mark stays legible on the accent.
        assert_eq!(
            mark(Some(ControlTarget::Glyph(0))).color,
            COLORS.control.hover_ink
        );

        // The mark is the shared component's own and never the 38px badge's: one set at the
        // circle's own size fills it edge to edge and reads as a glyph somebody drew a ring
        // around, which is the drift `control::GLYPH_SIZE` exists to stop.
        assert_eq!(mark(None).size, control::GLYPH_SIZE);
        assert_eq!(
            mark(Some(ControlTarget::Glyph(0))).size,
            control::GLYPH_SIZE
        );
        assert!(control::GLYPH_SIZE < action.width);
        assert_ne!(control::GLYPH_SIZE, BADGE_GLYPH_SIZE);
    }

    #[test]
    fn a_running_scan_says_so_with_its_mark_and_not_with_its_ground() {
        let scanning = |busy| {
            vec![Control {
                id: ControlId::WifiScan,
                section: None,
                glyph: if busy { "\u{f110}" } else { "\u{f0453}" },
                label: "Available networks".into(),
                kind: ControlKind::Scan { busy },
            }]
        };
        let idle = scanning(false);
        let busy = scanning(true);
        let layout = Layout::anchored(1920, 1080, 960.0, &busy, 0);
        let action = wifi_scan_action(layout.row_for(&busy, 0));
        let pill = |controls: &[Control], hover| {
            scan_control(controls, hover)
                .shapes
                .into_iter()
                .find(|shape| shape.bounds == action)
        };
        let spinning = |hover| {
            scan_control(&busy, hover)
                .rotated_icon_glyphs
                .into_iter()
                .next()
                .expect("the spinning mark")
                .glyph
                .style
        };

        // The ground does not move. Running is something this control is doing, not something
        // being done to it, and a surface changing tone while a scan ran would be answering a
        // press that a scan refuses — `target_at` and `press_intent` both turn one away.
        assert_eq!(
            pill(&idle, None)
                .expect("a resting control still stands on something")
                .fill,
            COLORS.panel
        );
        let running = pill(&busy, None).expect("a running scan still stands on it");
        assert_eq!(running.radii, CornerRadii::all(action.width * 0.5));
        assert_eq!(running.fill, COLORS.panel, "the ground moved with the scan");
        // What says "running" is the mark, in the accent this panel lights everything that is
        // doing something in.
        assert_eq!(spinning(None).color, COLORS.accent);
        assert_ne!(spinning(None).color, COLORS.text_muted);
        // At the same size as the resting mark, so the control does not resize as a scan starts.
        assert_eq!(spinning(None).size, control::GLYPH_SIZE);

        // And the pointer is answered while it runs the way it is answered at rest, because the
        // ground is the one thing that says where the pointer is.
        let hover = Some(ControlTarget::Glyph(0));
        assert_eq!(
            pill(&busy, hover)
                .expect("a running scan stays on its ground")
                .fill,
            COLORS.control.hover
        );
        assert_eq!(spinning(hover).color, COLORS.control.hover_ink);
    }

    #[test]
    fn terminal_detail_scroll_has_no_card_sized_tail() {
        let controls = [wifi_control(
            (0..50)
                .map(|index| wifi_option(&format!("Network {index}")))
                .collect(),
        )];
        let open = Some(Section::Wifi);
        let initial =
            Layout::anchored_open(640, 420, 320.0, BAR_BOTTOM_FALLBACK, &controls, 0, open);
        let layout = Layout::anchored_open(
            640,
            420,
            320.0,
            BAR_BOTTOM_FALLBACK,
            &controls,
            initial.max_scroll_for(&controls),
            open,
        );
        let viewport = layout.detail_viewport(&controls).expect("detail viewport");
        let last = layout.device(&controls, 0, 49);
        let tail = viewport.y + viewport.height - (last.y + last.height);

        assert!(tail >= 0.0);
        assert!(tail <= DEVICE_GAP + 0.5, "terminal tail was {tail}px");
    }

    #[test]
    fn keyboard_reveal_uses_the_device_option_line() {
        let controls = [wifi_control(
            (0..12)
                .map(|index| wifi_option(&format!("Network {index}")))
                .collect(),
        )];
        let open = Some(Section::Wifi);
        let initial =
            Layout::anchored_open(640, 360, 320.0, BAR_BOTTOM_FALLBACK, &controls, 0, open);
        let target = ControlTarget::Option { row: 0, option: 9 };
        let scroll = initial.reveal_target(&controls, target);
        let layout = Layout::anchored_open(
            640,
            360,
            320.0,
            BAR_BOTTOM_FALLBACK,
            &controls,
            scroll,
            open,
        );
        let viewport = layout.detail_viewport(&controls).expect("detail viewport");
        let entry = layout.device(&controls, 0, 9);

        assert!(scroll > 0);
        assert!(entry.y >= viewport.y);
        assert!(entry.y + entry.height <= viewport.y + viewport.height);
    }

    /// The fold cuts at the top of the viewport exactly as it does at the bottom: the sliver of a
    /// leading entry that still shows answers a press, and the part above the edge does not.
    #[test]
    fn a_leading_entry_the_fold_cuts_answers_only_where_it_shows() {
        let controls = [wifi_control(
            (0..12)
                .map(|index| wifi_option(&format!("Network {index}")))
                .collect(),
        )];
        let open = Some(Section::Wifi);
        let initial =
            Layout::anchored_open(640, 360, 320.0, BAR_BOTTOM_FALLBACK, &controls, 0, open);
        let layout = Layout::anchored_open(
            640,
            360,
            320.0,
            BAR_BOTTOM_FALLBACK,
            &controls,
            initial.max_scroll_for(&controls),
            open,
        );
        let viewport = layout.detail_viewport(&controls).expect("detail viewport");
        let (option, entry) = (0..12)
            .map(|option| (option, layout.device(&controls, 0, option)))
            .find(|(_, entry)| entry.y < viewport.y && entry.y + entry.height > viewport.y)
            .expect("terminal page has one clipped leading entry");
        let x = entry.x + 2.0;

        assert_eq!(layout.target_at(x, viewport.y - 1.0, &controls), None);
        assert_eq!(
            layout.target_at(x, viewport.y + 1.0, &controls),
            Some(ControlTarget::Entry { row: 0, option })
        );

        // The first card the fold spares answers too, so the page is not made inert.
        let (option, whole) = (0..12)
            .map(|option| (option, layout.device(&controls, 0, option)))
            .find(|(_, card)| {
                card.y >= viewport.y && card.y + card.height <= viewport.y + viewport.height
            })
            .expect("a whole card below it");
        assert_eq!(
            layout.target_at(x, whole.y + whole.height * 0.5, &controls),
            Some(ControlTarget::Entry { row: 0, option })
        );
    }

    /// The heights that once blanked the list. A viewport shorter than a card plus the frame above
    /// it holds no card whole, and the rule that drew only whole cards answered that by drawing
    /// nothing — a section reporting no networks when it had six. Cut cards remove the condition
    /// along with the rule: the list draws and answers a press at every one of them.
    #[test]
    fn a_viewport_too_short_for_a_whole_card_still_draws_the_list() {
        for height in [182, 183, 184, 185] {
            let controls = [wifi_control(
                (0..6)
                    .map(|index| wifi_option(&format!("Network {index}")))
                    .collect(),
            )];
            let open = Some(Section::Wifi);
            let layout =
                Layout::anchored_open(640, height, 320.0, BAR_BOTTOM_FALLBACK, &controls, 0, open);
            let viewport = layout.detail_viewport(&controls).expect("detail viewport");
            let first = layout.device(&controls, 0, 0);
            assert!(
                first.y < viewport.y || first.y + first.height > viewport.y + viewport.height,
                "at height {height} the first card is expected not to fit whole"
            );

            let mut view = view(&controls);
            view.open = open;
            view.width = 640;
            view.height = height;
            view.anchor_x = 320.0;
            let scene = compose(view);
            assert!(
                confined_shape(&scene, viewport, first),
                "the list is blank at height {height}"
            );
            assert!(
                confined(&scene, viewport, "Network 0", entry_baselines(first).0),
                "the first card's name is missing at height {height}"
            );
            assert_eq!(
                layout.target_at(first.x + 2.0, first.y + 2.0, &controls),
                Some(ControlTarget::Entry { row: 0, option: 0 }),
                "the list answers no press at height {height}"
            );
        }
    }

    /// Nothing may be left permanently out of reach. Scrolling is row-based and the final page is
    /// aligned on a card boundary, so at maximum scroll the last card of a list is drawn and
    /// pressable — including at 182, where the viewport measures barely one card.
    #[test]
    fn the_last_card_of_a_long_list_is_painted_at_maximum_scroll() {
        for height in [182, 200, 240, 360, 439, 520, 648, 720, 900, 1080] {
            for count in [1usize, 3, 7, 10, 12, 25] {
                let controls = [wifi_control(
                    (0..count)
                        .map(|index| wifi_option(&format!("Network {index}")))
                        .collect(),
                )];
                let open = Some(Section::Wifi);
                let initial = Layout::anchored_open(
                    640,
                    height,
                    320.0,
                    BAR_BOTTOM_FALLBACK,
                    &controls,
                    0,
                    open,
                );
                let scroll = initial.max_scroll_for(&controls);
                let layout = Layout::anchored_open(
                    640,
                    height,
                    320.0,
                    BAR_BOTTOM_FALLBACK,
                    &controls,
                    scroll,
                    open,
                );
                let last = layout.device(&controls, 0, count - 1);

                let mut view = view(&controls);
                view.open = open;
                view.width = 640;
                view.height = height;
                view.anchor_x = 320.0;
                view.scroll = scroll;
                let scene = compose(view);
                assert!(
                    scene.shapes.iter().any(|shape| shape.bounds == last),
                    "the last of {count} cards is unreachable on a {height}px screen"
                );
                assert_eq!(
                    layout.target_at(last.x + 2.0, last.y + last.height * 0.5, &controls),
                    Some(ControlTarget::Entry {
                        row: 0,
                        option: count - 1
                    }),
                    "the last of {count} cards answers no press on a {height}px screen"
                );
            }
        }
    }

    #[test]
    fn one_five_and_fifty_detail_items_keep_bounded_windows() {
        for count in [1, 5, 50] {
            let controls = [wifi_control(
                (0..count)
                    .map(|index| wifi_option(&format!("Network {index}")))
                    .collect(),
            )];
            let open = Some(Section::Wifi);
            let initial =
                Layout::anchored_open(420, 180, 210.0, BAR_BOTTOM_FALLBACK, &controls, 0, open);
            let maximum = initial.max_scroll_for(&controls);
            for scroll in 0..=maximum {
                let layout = Layout::anchored_open(
                    420,
                    180,
                    210.0,
                    BAR_BOTTOM_FALLBACK,
                    &controls,
                    scroll,
                    open,
                );
                let viewport = layout.detail_viewport(&controls).expect("detail viewport");
                let visible: Vec<_> = (0..count)
                    .filter(|option| {
                        let entry = layout.device(&controls, 0, *option);
                        entry.y < viewport.y + viewport.height
                            && entry.y + entry.height > viewport.y
                    })
                    .collect();
                let unique: std::collections::HashSet<_> = visible.iter().copied().collect();
                assert!(!visible.is_empty());
                assert_eq!(unique.len(), visible.len());
                assert!(visible.iter().all(|option| *option < count));
            }
        }
    }

    // --- the per-application level -------------------------------------------------------

    #[test]
    fn an_application_level_stacks_a_name_line_over_a_track_line() {
        // The shape the whole row is built on: two lines centered as one block, with the picture
        // and the mute standing against the pair rather than against either half.
        let rows = [app_row(
            "mpv",
            60,
            false,
            model::AppStream {
                subtitle: Some("Big Buck Bunny".into()),
                icon: None,
            },
        )];
        let layout = Layout::anchored(1920, 1080, 960.0, &rows, 0);
        let row = layout.row_for(&rows, 0);
        let (name, _) = layout.app_labels(&rows, 0, true);
        let track = layout.track(&rows, 0);
        let icon = layout.glyph_for(&rows, 0);
        let mute = layout.mute(&rows, 0).expect("an application level mutes");

        // The name is on the upper line and the track on the lower, in that order and clear of
        // each other.
        assert!(name.y + name.height <= track.y, "{name:?} {track:?}");
        // The block is centered: the air above the name and under the knob are the same.
        let knob = layout.handle(&rows, 0, 60);
        let above = name.y - row.y;
        let below = row.y + row.height - (knob.y + knob.height);
        assert!((above - below).abs() < 1.0, "{above} vs {below}");
        // Both outer columns center against the whole row, which is the whole block.
        for column in [icon, mute] {
            let center = column.y + column.height * 0.5;
            assert!(
                (center - (row.y + row.height * 0.5)).abs() < 0.01,
                "{column:?} is not centered against the row"
            );
        }
        // The words and the track share one leading edge: the track is the sibling below them.
        assert_eq!(name.x, track.x);
        // And the reading is the trailing end of the name's own line, not a column beside the
        // track.
        let reading = layout.app_value(&rows, 0);
        assert_eq!(reading.y, name.y);
        assert_eq!(reading.width, VALUE_WIDTH);
        assert_eq!(reading.x + reading.width, track.x + track.width);
    }

    #[test]
    fn the_icon_slot_is_reserved_whether_or_not_a_picture_resolves() {
        // A row that reserved its leading space only when a bitmap arrived would move its own
        // words as the icons load.
        let named = [app_row(
            "mpv",
            60,
            false,
            model::AppStream {
                subtitle: None,
                icon: Some(model::AppIcon {
                    desktop_entry: "mpv.desktop".into(),
                    icon_name: "mpv".into(),
                }),
            },
        )];
        let bare = [app_row("mpv", 60, false, model::AppStream::default())];
        let with = Layout::anchored(1920, 1080, 960.0, &named, 0);
        let without = Layout::anchored(1920, 1080, 960.0, &bare, 0);

        assert_eq!(with.glyph_for(&named, 0), without.glyph_for(&bare, 0));
        assert_eq!(with.track(&named, 0), without.track(&bare, 0));
        assert_eq!(
            with.app_labels(&named, 0, false).0,
            without.app_labels(&bare, 0, false).0
        );

        // Drawn, the slot is one icon either way: with a bitmap to fetch, or with the fallback
        // mark alone and no request behind it.
        let drawn = compose(view(&named));
        assert_eq!(drawn.icons.len(), 1);
        assert_eq!(drawn.icons[0].bounds, with.glyph_for(&named, 0));
        assert!(drawn.icons[0].bitmap.is_some());
        assert_eq!(drawn.icon_requests.len(), 1);
        assert_eq!(drawn.icon_requests[0].width, APP_ICON);

        let plain = compose(view(&bare));
        assert_eq!(plain.icons.len(), 1);
        assert_eq!(plain.icons[0].bounds, without.glyph_for(&bare, 0));
        assert!(plain.icons[0].bitmap.is_none());
        assert!(plain.icon_requests.is_empty());
        // Nothing resolved is still a slot with something in it, in the ink a stand-in wears.
        assert_eq!(
            plain.icons[0].fallback.style.color,
            Colors::resolve(&Theme::DEFAULT.palette).text_muted
        );
    }

    #[test]
    fn a_long_application_name_is_cut_rather_than_allowed_to_push_its_neighbours() {
        let long = "A Program With A Preposterously Long Name That Nobody Would Ever Ship";
        let rows = [app_row(
            long,
            60,
            false,
            model::AppStream {
                subtitle: Some("and a track title just as long as the name above it".into()),
                icon: None,
            },
        )];
        let layout = Layout::anchored(1920, 1080, 960.0, &rows, 0);
        let (name, subtitle) = layout.app_labels(&rows, 0, true);
        let subtitle = subtitle.expect("something is playing");
        let reading = layout.app_value(&rows, 0);

        // Neither label reaches the reading, and neither is squeezed out of existence.
        assert!(subtitle.x + subtitle.width <= reading.x - APP_VALUE_GAP + 0.01);
        assert!(name.width >= APP_LABEL_FLOOR);
        assert!(subtitle.width >= APP_LABEL_FLOOR);
        // They do not overlap: the subtitle begins after the name's own box.
        assert!(name.x + name.width <= subtitle.x);

        // Both are drawn on one line with the ellipsis policy, so the cut is a cut and not a wrap.
        let scene = compose(view(&rows));
        let name_run = scene
            .text
            .iter()
            .find(|item| item.content == long)
            .expect("the name is drawn");
        let constraint = name_run.constraint.expect("a bounded run");
        assert_eq!(constraint.maximum_lines, 1);
        assert_eq!(constraint.overflow, TextOverflow::EndEllipsis);
        assert_eq!(constraint.maximum_width, name.width);
    }

    #[test]
    fn an_application_playing_nothing_it_can_name_gives_its_whole_line_to_the_name() {
        let with = [app_row(
            "mpv",
            60,
            false,
            model::AppStream {
                subtitle: Some("Big Buck Bunny".into()),
                icon: None,
            },
        )];
        let without = [app_row("mpv", 60, false, model::AppStream::default())];
        let layout = Layout::anchored(1920, 1080, 960.0, &with, 0);

        let (shared, second) = layout.app_labels(&with, 0, true);
        let (whole, none) = layout.app_labels(&without, 0, false);
        assert!(second.is_some());
        assert!(none.is_none());
        assert!(whole.width > shared.width);
        // The line the name had to itself runs the full budget: everything from the picture to
        // the air before the reading.
        let reading = layout.app_value(&without, 0);
        assert_eq!(whole.x + whole.width, reading.x - APP_VALUE_GAP);

        // And nothing is drawn where the second label would have been.
        let scene = compose(view(&without));
        assert_eq!(
            scene
                .text
                .iter()
                .filter(|item| item.content == "mpv")
                .count(),
            1
        );
        assert!(
            scene
                .text
                .iter()
                .all(|item| item.content != "Big Buck Bunny")
        );
    }

    #[test]
    fn the_trailing_control_is_what_a_press_on_it_resolves_to() {
        let rows = [app_row("mpv", 60, false, model::AppStream::default())];
        let layout = Layout::anchored(1920, 1080, 960.0, &rows, 0);
        let mute = layout.mute(&rows, 0).expect("an application level mutes");

        assert_eq!(
            layout.target_at(mute.x + mute.width * 0.5, mute.y + mute.height * 0.5, &rows),
            Some(ControlTarget::Mute(0))
        );
        // And it is what the walk offers, after the sidebar tabs, settings button, and track.
        let mut expected: Vec<ControlTarget> =
            Tab::ALL.into_iter().map(ControlTarget::Sidebar).collect();
        expected.extend([
            ControlTarget::Settings,
            ControlTarget::Track(0),
            ControlTarget::Mute(0),
        ]);
        assert_eq!(layout.targets(&rows), expected);
        // The leading slot is the program's picture now and answers nothing at all.
        let icon = layout.glyph_for(&rows, 0);
        assert_ne!(
            layout.target_at(icon.x + icon.width * 0.5, icon.y + icon.height * 0.5, &rows),
            Some(ControlTarget::Glyph(0))
        );
    }

    #[test]
    fn an_application_level_reads_as_the_same_slider_the_quick_levels_are() {
        // The user's own requirement: one slider style in the panel. Same rail, same knob, same
        // fill — only the length differs, because one of them shares its row with words.
        let app = [app_row("mpv", 60, false, model::AppStream::default())];
        let quick = [quick_row(60)];
        let app_layout = Layout::anchored(1920, 1080, 960.0, &app, 0);
        let quick_layout = Layout::anchored(1920, 1080, 960.0, &quick, 0);

        let app_track = app_layout.track(&app, 0);
        let quick_track = quick_layout.track(&quick, 0);
        assert_eq!(app_track.height, quick_track.height);
        assert_eq!(app_track.height, TRACK_HEIGHT);
        let app_knob = app_layout.handle(&app, 0, 60);
        let quick_knob = quick_layout.handle(&quick, 0, 60);
        assert_eq!(app_knob.width, quick_knob.width);
        assert_eq!(app_knob.height, HANDLE_SIZE);

        // The quick row's own geometry is exactly what it was before the two were unified.
        assert_eq!(quick_track.height, 8.0);
        assert_eq!(quick_knob.width, 14.0);
        assert_eq!(
            quick_track.y,
            quick_layout.row_for(&quick, 0).y + (ROW_HEIGHT - 8.0) * 0.5
        );
        assert_eq!(
            quick_track.x,
            quick_layout.row_for(&quick, 0).x + REPORT_INSET + QUICK_ICON_WIDTH + TRACK_INSET * 0.5
        );

        // Both are drawn the same way: a rail, an accent fill stopping under the knob, and a
        // knob with the accent's ring on it.
        let colors = Colors::resolve(&Theme::DEFAULT.palette);
        for (rows, layout) in [(&app[..], app_layout), (&quick[..], quick_layout)] {
            let scene = compose(view(rows));
            let track = layout.track(rows, 0);
            let knob = layout.handle(rows, 0, 60);
            assert!(
                scene
                    .shapes
                    .iter()
                    .any(|shape| shape.bounds == track && shape.fill == colors.slider_track)
            );
            let fill = Rect::new(
                track.x,
                track.y,
                knob.x + knob.width * 0.5 - track.x,
                track.height,
            );
            assert!(
                scene
                    .shapes
                    .iter()
                    .any(|shape| shape.bounds == fill && shape.fill == colors.accent),
                "no accent fill stopping under the knob"
            );
            assert!(
                scene.shapes.iter().any(|shape| shape.bounds == knob
                    && shape.fill == colors.panel
                    && shape
                        .border
                        .is_some_and(|border| border.color == colors.accent)),
                "no knob with the accent's ring"
            );
        }
    }

    #[test]
    fn a_silenced_application_says_so_at_the_control_that_silenced_it() {
        // Never in red, which this shell does not use, and never by dimming the whole row: a row
        // that went grey would be saying the control cannot be reached, which is what an
        // unavailable level looks like. The mute is a toggle that is on, so it wears the accent
        // every other engaged control in this panel wears — and the fill goes quiet, because the
        // level is still set and the user gets it back on unmute.
        let colors = Colors::resolve(&Theme::DEFAULT.palette);
        let rows = [app_row("mpv", 60, true, model::AppStream::default())];
        let layout = Layout::anchored(1920, 1080, 960.0, &rows, 0);
        let scene = compose(view(&rows));
        let mute = layout.mute(&rows, 0).expect("an application level mutes");
        let track = layout.track(&rows, 0);
        let knob = layout.handle(&rows, 0, 60);

        assert!(
            scene
                .shapes
                .iter()
                .any(|shape| shape.bounds == mute && shape.fill == colors.accent),
            "the control that silenced it does not read as switched on"
        );
        let fill = Rect::new(
            track.x,
            track.y,
            knob.x + knob.width * 0.5 - track.x,
            track.height,
        );
        assert!(
            scene
                .shapes
                .iter()
                .any(|shape| shape.bounds == fill && shape.fill == colors.text_muted)
        );
        // The row's own plate is untouched: silenced is not unavailable.
        assert!(
            scene
                .shapes
                .iter()
                .any(|shape| shape.bounds == layout.row_for(&rows, 0) && shape.fill == colors.row)
        );
    }

    #[test]
    fn spanish_scene_translates_control_labels_and_keeps_username_verbatim() {
        let mut connected_wifi = wifi_option("CafeWifi");
        connected_wifi.is_default = true;
        connected_wifi.removable = true;
        connected_wifi.meta = Some("85% · Connected".into());
        let rows = [
            Control {
                id: ControlId::Heading("Output volume"),
                section: None,
                label: "Output volume".to_owned(),
                glyph: "",
                kind: ControlKind::Heading,
            },
            wifi_control(vec![connected_wifi]),
        ];
        let mut v = view(&rows);
        v.name = Some("Active");
        v.uptime = Some("up 0 days, 3 hours, 12 minutes");
        let scene = compose_in(v, Language::Es, None);
        let texts: Vec<&str> = scene
            .text
            .iter()
            .chain(scene.confined_text.iter().map(|(_, run)| run))
            .map(|run| run.content.as_str())
            .collect();
        assert!(texts.contains(&"Active"), "real username stays verbatim");
        assert!(texts.contains(&"activo 0 días, 3 horas, 12 minutos"));
        assert!(texts.contains(&"Volumen de salida"));
        assert!(texts.contains(&"CafeWifi"));
        assert!(texts.contains(&"85% · Conectado"));
        assert!(texts.contains(&"Desconectar"));
        assert!(texts.contains(&"Olvidar"));
    }

    #[test]
    fn detail_tab_empty_states_center_without_boxes_and_inline_empties_stay_plateless() {
        let colors = Colors::resolve(&Theme::DEFAULT.palette);
        let bt_off = [Control {
            id: ControlId::Heading("Bluetooth is off"),
            section: None,
            glyph: "\u{f00b2}",
            label: "Bluetooth is off".into(),
            kind: ControlKind::Empty {
                detail: String::new(),
            },
        }];
        let header = TabHeader {
            title: "Bluetooth",
            subtitle: Some("hci0 · Off".into()),
            accessory: HeaderAccessory::Toggle {
                on: false,
                enabled: true,
            },
        };
        let layout = Layout::anchored_tab(
            1920,
            1080,
            960.0,
            BAR_BOTTOM_FALLBACK,
            Tab::Bluetooth,
            &bt_off,
            0,
        )
        .with_header_toggle(true);
        let vp = layout.scroll_viewport(&bt_off);
        let scene = compose_tab(
            view(&bt_off),
            Tab::Bluetooth,
            Language::Es,
            Some(&header),
            None,
            None,
            SidebarIndicators::default(),
        );
        // Zero row plates drawn for the centered empty state.
        assert!(
            !scene.shapes.iter().any(|shape| shape.fill == colors.row),
            "whole-tab empty state must not draw a card box"
        );
        // Centered icon glyph sits inside the viewport in muted ink.
        assert_eq!(scene.clipped_icon_glyphs.len(), 1);
        assert_eq!(
            scene.clipped_icon_glyphs[0].1.glyph.style.color,
            colors.text_muted
        );
        // Single crisp translated line centered inside the middle of the viewport.
        assert_eq!(scene.confined_text.len(), 1);
        let title = &scene.confined_text[0].1;
        assert_eq!(title.content, "Bluetooth apagado");
        assert_eq!(
            title.constraint.map(|c| c.alignment),
            Some(TextAlignment::Center)
        );
        assert!(
            title.baseline.1 > vp.y + vp.height * 0.35
                && title.baseline.1 < vp.y + vp.height * 0.65,
            "empty state title should sit vertically centered in viewport: {} vs {:?}",
            title.baseline.1,
            vp
        );

        // Header title baseline stays fixed whether a subtitle is present or absent (no jump).
        let header_no_sub = TabHeader {
            title: "Sound",
            subtitle: None,
            accessory: HeaderAccessory::Reading {
                text: "60%".into(),
                active: true,
            },
        };
        let header_with_sub = TabHeader {
            title: "Sound",
            subtitle: Some("Built-in Speakers".into()),
            accessory: HeaderAccessory::Reading {
                text: "60%".into(),
                active: true,
            },
        };
        // Inline empty list inside a populated detail tab (e.g. Sound with no app streams)
        // stays plateless, compact, and single-line centered.
        let sound_rows = [
            Control {
                id: ControlId::OutputLevel,
                section: None,
                glyph: "\u{f057e}",
                label: "Output volume".into(),
                kind: ControlKind::Slider {
                    value: 60,
                    muted: false,
                    app: None,
                },
            },
            Control {
                id: ControlId::Heading("Application Volumes"),
                section: None,
                glyph: "",
                label: "Application Volumes".into(),
                kind: ControlKind::Heading,
            },
            Control {
                id: ControlId::Streams,
                section: None,
                glyph: "",
                label: "No application audio".into(),
                kind: ControlKind::Empty {
                    detail: "No application playback streams are currently available.".into(),
                },
            },
        ];
        let sound_layout = Layout::anchored_tab(
            1920,
            1080,
            960.0,
            BAR_BOTTOM_FALLBACK,
            Tab::Sound,
            &sound_rows,
            0,
        );
        let scene_no_sub = compose_tab(
            view(&sound_rows),
            Tab::Sound,
            Language::En,
            Some(&header_no_sub),
            None,
            None,
            SidebarIndicators::default(),
        );
        let scene_with_sub = compose_tab(
            view(&sound_rows),
            Tab::Sound,
            Language::En,
            Some(&header_with_sub),
            None,
            None,
            SidebarIndicators::default(),
        );
        let y_no_sub = scene_no_sub
            .text
            .iter()
            .find(|run| run.content == "Sound")
            .unwrap()
            .baseline
            .1;
        let y_with_sub = scene_with_sub
            .text
            .iter()
            .find(|run| run.content == "Sound")
            .unwrap()
            .baseline
            .1;
        assert_eq!(y_no_sub, y_with_sub);
        assert_eq!(y_no_sub, sound_layout.tab_header().y + 20.0);

        let empty_row_bounds = sound_layout.row_for(&sound_rows, 2);
        assert_eq!(empty_row_bounds.height, DETAIL_EMPTY_HEIGHT);
        assert!(
            !scene_with_sub
                .shapes
                .iter()
                .any(|shape| shape.bounds == empty_row_bounds && shape.fill == colors.row),
            "inline empty row in a detail tab must not draw a card box"
        );
        let inline_title = scene_with_sub
            .confined_text
            .iter()
            .find(|(_, run)| run.content == "No application audio")
            .map(|(_, run)| run)
            .expect("inline empty title");
        assert_eq!(
            inline_title.constraint.map(|c| c.alignment),
            Some(TextAlignment::Center)
        );
        assert_eq!(inline_title.style.color, colors.text_muted);
        assert!(
            !scene_with_sub.confined_text.iter().any(|(_, run)| {
                run.content == "No application playback streams are currently available."
            }),
            "verbose inline detail sentence should not clutter detail tabs"
        );
    }
}
