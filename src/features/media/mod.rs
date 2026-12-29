//! The resident chooses one player for every output and the Control Center.

use crate::platform::icon::IconPixels;
use std::sync::Arc;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Button {
    Player,
    Shuffle,
    Previous,
    PlayPause,
    Next,
    Repeat,
    Seek,
}

impl Button {
    pub const ALL: [Self; 7] = [
        Self::Player,
        Self::Shuffle,
        Self::Previous,
        Self::PlayPause,
        Self::Next,
        Self::Repeat,
        Self::Seek,
    ];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Controls {
    pub enabled: u8,
    pub playing: bool,
    pub shuffle: Option<bool>,
    pub repeat: Option<Repeat>,
}

impl Controls {
    pub fn allows(self, button: Button) -> bool {
        self.enabled & (1 << button as u8) != 0
    }

    pub fn enable(&mut self, button: Button) {
        self.enabled |= 1 << button as u8;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Repeat {
    Off,
    Playlist,
    Track,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NowPlaying {
    /// New for every player/track change; late gestures must not affect another track.
    pub generation: u64,
    pub source: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub controls: Controls,
    pub art: Option<Arc<IconPixels>>,
    pub position: Option<f64>,
    pub length: f64,
    pub rate: f64,
    pub sampled: Instant,
}

impl NowPlaying {
    #[cfg(test)]
    pub(crate) fn sample() -> Self {
        Self {
            generation: 1,
            source: "Player".into(),
            title: "Title".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            controls: Controls {
                enabled: 127,
                playing: true,
                shuffle: Some(false),
                repeat: Some(Repeat::Off),
            },
            art: None,
            position: Some(30.0),
            length: 120.0,
            rate: 1.0,
            sampled: Instant::now(),
        }
    }

    pub fn elapsed(&self, now: Instant) -> Option<f64> {
        let mut value = self.position?;
        if self.controls.playing {
            value += now.saturating_duration_since(self.sampled).as_secs_f64() * self.rate;
        }
        Some(value.clamp(0.0, self.length))
    }

    /// The generation already covers owner, track, title and artwork. Compare
    /// position at the same instant, allowing for D-Bus latency. Keep the last
    /// published sample as the baseline so small errors cannot accumulate.
    pub fn matches_projection(&self, next: &Self) -> bool {
        self.generation == next.generation
            && self.controls == next.controls
            && self.artist == next.artist
            && self.album == next.album
            && self.length == next.length
            && self.rate == next.rate
            && match (self.elapsed(next.sampled), next.position) {
                (None, None) => true,
                (Some(expected), Some(actual)) => (expected - actual).abs() < 0.1,
                _ => false,
            }
    }

    pub fn fraction(&self, now: Instant) -> Option<f64> {
        if self.length > 0.0 {
            self.elapsed(now).map(|position| position / self.length)
        } else {
            None
        }
    }
}

/// Names are unique bus owners, not application labels. Keep a pause stable, but
/// follow a newly playing source until the user explicitly chooses another one.
#[derive(Default)]
pub(crate) struct Selection {
    active: Option<String>,
    playing: Vec<String>,
    pinned: bool,
}

impl Selection {
    pub fn select(&mut self, players: &[(&str, bool)], cycle: bool) -> Option<usize> {
        let current = players
            .iter()
            .position(|(name, _)| Some(*name) == self.active.as_deref());
        if current.is_none() {
            self.pinned = false;
        }
        let started = players
            .iter()
            .position(|(name, playing)| *playing && !self.playing.iter().any(|old| old == name));
        let selected = if cycle && players.len() > 1 {
            self.pinned = true;
            Some((current.unwrap_or(0) + 1) % players.len())
        } else if self.pinned {
            current
        } else {
            started
                .or(current.filter(|&i| players[i].1))
                .or_else(|| players.iter().position(|p| p.1))
                .or(current)
                .or_else(|| (!players.is_empty()).then_some(0))
        };
        self.active = selected.map(|i| players[i].0.to_owned());
        self.playing = players
            .iter()
            .filter(|p| p.1)
            .map(|p| p.0.to_owned())
            .collect();
        selected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_requires_a_positive_duration_and_a_position() {
        let mut state = NowPlaying::sample();
        assert_eq!(state.fraction(state.sampled), Some(0.25));
        state.length = 0.0;
        assert_eq!(state.fraction(state.sampled), None);
        state.length = 120.0;
        state.position = None;
        assert_eq!(state.fraction(state.sampled), None);
    }

    #[test]
    fn media_redundant_samples_dont_mask_seeks_or_control_changes() {
        let state = NowPlaying::sample();
        let mut next = state.clone();
        next.sampled += std::time::Duration::from_secs(3);
        next.position = Some(33.01);
        assert!(state.matches_projection(&next));
        next.position = Some(30.0);
        assert!(!state.matches_projection(&next));
        next.position = Some(33.0);
        next.controls.playing = false;
        assert!(!state.matches_projection(&next));
        next.controls.playing = true;
        next.generation += 1;
        assert!(!state.matches_projection(&next));
    }

    #[test]
    fn follows_playback_until_pinned_and_forgets_a_vanished_owner() {
        let mut selection = Selection::default();
        assert_eq!(
            selection.select(&[("a", true), ("b", false)], false),
            Some(0)
        );
        assert_eq!(
            selection.select(&[("a", true), ("b", true)], false),
            Some(1)
        );
        assert_eq!(
            selection.select(&[("a", false), ("b", false)], false),
            Some(1)
        );
        assert_eq!(
            selection.select(&[("a", false), ("b", true)], true),
            Some(0)
        );
        assert_eq!(
            selection.select(&[("a", false), ("b", true)], false),
            Some(0)
        );
        assert_eq!(selection.select(&[("b", true)], false), Some(0));
        assert_eq!(selection.select(&[], false), None);
    }
}
