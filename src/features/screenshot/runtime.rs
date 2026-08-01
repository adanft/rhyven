use super::input;
use super::model::ScreenshotModel;
use super::scene;
use super::ui::layout::Layout;
use crate::runtime::overlay::{OverlayEffect, OverlayFeature, OverlayScene, OverlaySession};

#[derive(Default)]
pub(crate) struct ScreenshotFeature {
    model: ScreenshotModel,
    width: i32,
    height: i32,
}

impl OverlayFeature for ScreenshotFeature {
    fn resized(&mut self, width: i32, height: i32) {
        self.width = width;
        self.height = height;
    }

    fn pointer_press(&mut self, x: i32, y: i32) -> OverlayEffect {
        input::pointer_press(
            &mut self.model,
            Layout::centered(self.width, self.height),
            x,
            y,
        )
    }

    fn escape(&mut self) -> OverlayEffect {
        input::escape(&mut self.model)
    }

    fn scene(&self, width: i32, height: i32) -> OverlayScene {
        scene::scene(self.model, width, height)
    }
}

pub(crate) fn run() -> Result<(), String> {
    OverlaySession::new(ScreenshotFeature::default()).run()
}
