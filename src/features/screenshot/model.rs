#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    All,
    Monitor,
    Window,
    Area,
}

impl Target {
    /// The name a target travels under between the overlay and its detached capture process.
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Monitor => "monitor",
            Self::Window => "window",
            Self::Area => "area",
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        [Self::All, Self::Monitor, Self::Window, Self::Area]
            .into_iter()
            .find(|target| target.key() == value)
    }
}

/// The delays the tool offers.
///
/// A short fixed list rather than a free number. A capture delay exists to get whoever pressed the
/// button out of the frame, and the answers that serve that are few and already known — a spinner
/// asks someone to compose a number when every useful one is already on screen.
pub(crate) const DELAY_OPTIONS: [u8; 5] = [0, 3, 5, 10, 15];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScreenshotModel {
    pub(crate) target: Target,
    pub(crate) include_cursor: bool,
    /// Which of [`DELAY_OPTIONS`] is chosen, by position rather than by value: the row is drawn
    /// from the same list, so a position can never name a delay the row does not offer.
    pub(crate) delay: usize,
    pub(crate) hovered_target: Option<Target>,
    pub(crate) hovered_delay: Option<usize>,
    /// Whether the pointer sits on the cursor switch or its word — both press, so both hover.
    pub(crate) hovered_switch: bool,
    pub(crate) dismissed: bool,
    pub(crate) capture_requested: bool,
}

impl Default for ScreenshotModel {
    fn default() -> Self {
        Self {
            target: Target::All,
            // Off. A pointer in a screenshot is almost always the pointer that pressed the
            // button, standing over the thing the shot was taken to show.
            include_cursor: false,
            delay: 0,
            hovered_target: None,
            hovered_delay: None,
            hovered_switch: false,
            dismissed: false,
            capture_requested: false,
        }
    }
}

impl ScreenshotModel {
    /// How long the chosen option waits, in seconds.
    pub(crate) fn delay_seconds(&self) -> u8 {
        DELAY_OPTIONS[self.delay.min(DELAY_OPTIONS.len() - 1)]
    }

    /// Picks one option outright, which is what a press on it means.
    pub(crate) fn select_delay(&mut self, index: usize) -> bool {
        if index >= DELAY_OPTIONS.len() || index == self.delay {
            return false;
        }
        self.delay = index;
        true
    }

    /// Steps through the options, wrapping at both ends.
    ///
    /// Wrapping rather than stopping because the list is short and circular in use: someone
    /// stepping past the longest delay wants the shortest, not to be told there is no more.
    pub(crate) fn cycle_delay(&mut self, direction: i32) -> bool {
        let count = DELAY_OPTIONS.len();
        let step = direction.rem_euclid(count as i32) as usize;
        let next = (self.delay + step) % count;
        if next == self.delay {
            return false;
        }
        self.delay = next;
        true
    }

    pub(crate) fn request_capture(&mut self) {
        self.capture_requested = true;
    }

    pub(crate) fn select_previous_target(&mut self) -> bool {
        let previous = match self.target {
            Target::All => return false,
            Target::Monitor => Target::All,
            Target::Window => Target::Monitor,
            Target::Area => Target::Window,
        };
        self.target = previous;
        true
    }

    pub(crate) fn select_next_target(&mut self) -> bool {
        let next = match self.target {
            Target::All => Target::Monitor,
            Target::Monitor => Target::Window,
            Target::Window => Target::Area,
            Target::Area => return false,
        };
        self.target = next;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{DELAY_OPTIONS, ScreenshotModel, Target};

    #[test]
    fn the_tool_opens_on_the_whole_screen_with_no_cursor_and_no_wait() {
        assert_eq!(
            ScreenshotModel::default(),
            ScreenshotModel {
                target: Target::All,
                include_cursor: false,
                delay: 0,
                hovered_target: None,
                hovered_delay: None,
                hovered_switch: false,
                dismissed: false,
                capture_requested: false,
            }
        );
        // The first option is the one that does not wait, so opening the tool and pressing at
        // once takes the shot rather than starting a countdown nobody asked for.
        assert_eq!(ScreenshotModel::default().delay_seconds(), 0);
    }

    #[test]
    fn the_offered_delays_climb_and_start_at_none() {
        assert_eq!(DELAY_OPTIONS[0], 0);
        assert!(DELAY_OPTIONS.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn picking_a_delay_names_a_position_in_the_row_that_is_drawn() {
        let mut model = ScreenshotModel::default();

        assert!(model.select_delay(2));
        assert_eq!(model.delay_seconds(), DELAY_OPTIONS[2]);
        // Picking the one already picked is not a change, and neither is naming one the row does
        // not offer — a position out of range would otherwise index past the drawn options.
        assert!(!model.select_delay(2));
        assert!(!model.select_delay(DELAY_OPTIONS.len()));
        assert_eq!(model.delay, 2);
    }

    #[test]
    fn stepping_through_the_delays_wraps_at_both_ends() {
        let mut model = ScreenshotModel::default();
        let last = DELAY_OPTIONS.len() - 1;

        // The list is short and circular in use: stepping past the longest wants the shortest,
        // not to be told there is no more.
        assert!(model.cycle_delay(-1));
        assert_eq!(model.delay, last);
        assert!(model.cycle_delay(1));
        assert_eq!(model.delay, 0);
    }

    #[test]
    fn target_selection_stops_at_each_end() {
        let mut model = ScreenshotModel::default();
        assert!(!model.select_previous_target());
        assert_eq!(model.target, Target::All);
        assert!(model.select_next_target());
        assert_eq!(model.target, Target::Monitor);
        model.target = Target::Area;
        assert!(!model.select_next_target());
        assert_eq!(model.target, Target::Area);
    }

    #[test]
    fn hover_state_starts_clear() {
        let model = ScreenshotModel::default();
        assert_eq!(model.hovered_target, None);
        assert_eq!(model.hovered_delay, None);
    }

    #[test]
    fn capture_is_requested_only_when_asked_for() {
        let mut model = ScreenshotModel::default();
        assert!(!model.capture_requested);
        model.request_capture();
        assert!(model.capture_requested);
    }
}
