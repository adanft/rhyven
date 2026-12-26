use crate::features::bar::config::MediaMode;
use crate::features::bar::model::{ModuleContent, ModuleId, ModuleTint};
use crate::features::media::NowPlaying;

pub(crate) fn media(state: &NowPlaying, mode: MediaMode) -> ModuleContent {
    let (glyph, tint, text_tint) = if state.controls.playing {
        ("\u{f075a}", ModuleTint::Accent, ModuleTint::Normal)
    } else {
        ("\u{f03e4}", ModuleTint::Muted, ModuleTint::Muted)
    };
    let mut module = match mode {
        MediaMode::Compact => ModuleContent::glyph(ModuleId::Media, glyph, tint),
        MediaMode::Full if !state.artist.is_empty() => ModuleContent::valued(
            ModuleId::Media,
            glyph,
            format!("{} — {}", state.title, state.artist),
            tint,
        ),
        _ => ModuleContent::valued(ModuleId::Media, glyph, &state.title, tint),
    };
    for reading in &mut module.readings {
        reading.tint = text_tint;
    }
    if state.art.is_some() {
        module.with_bitmap_slot()
    } else {
        module
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn modes_share_one_control_and_omit_missing_artist() {
        let mut state = NowPlaying::sample();
        let compact = media(&state, MediaMode::Compact);
        assert!(compact.id.is_control());
        assert!(!compact.glyph.is_empty());
        assert_eq!(compact.value(), None);
        assert_eq!(media(&state, MediaMode::Normal).value(), Some("Title"));
        assert_eq!(
            media(&state, MediaMode::Full).value(),
            Some("Title — Artist")
        );
        state.artist.clear();
        assert_eq!(media(&state, MediaMode::Full).value(), Some("Title"));
        state.art = Some(std::sync::Arc::new(crate::platform::icon::IconPixels {
            width: 1,
            height: 1,
            pixels: vec![255; 4],
        }));
        for mode in [MediaMode::Compact, MediaMode::Normal, MediaMode::Full] {
            assert!(media(&state, mode).bitmap_slot);
        }
        assert_eq!(
            media(&state, MediaMode::Normal).readings[0].tint,
            ModuleTint::Normal
        );
        state.controls.playing = false;
        assert_eq!(
            media(&state, MediaMode::Normal).readings[0].tint,
            ModuleTint::Muted
        );
        assert_eq!(media(&state, MediaMode::Compact).tint, ModuleTint::Muted);
    }
}
