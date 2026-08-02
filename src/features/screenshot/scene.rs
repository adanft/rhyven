use super::model::{ScreenshotModel, Target};
use super::ui::{layout::Layout, theme};
use crate::runtime::overlay::{OverlayImage, OverlayScene, OverlayText};
use crate::shared::ui::{Border, CornerRadii, FontStack, RoundedRect, TextStyle};
use std::path::PathBuf;

const SCREENSHOT_IMAGE: &str = "/home/dioby/Wallpapers/570424.png";

pub(crate) fn scene(model: ScreenshotModel, width: i32, height: i32) -> OverlayScene {
    let layout = Layout::centered(width, height);
    let mut panel = RoundedRect::new(
        layout.modal,
        CornerRadii::all(theme::PANEL_RADIUS),
        theme::PANEL,
    );
    panel.border = Some(Border {
        width: 2.0,
        color: theme::BORDER,
    });
    let mut shapes = vec![panel];
    for (target, bounds) in layout.targets {
        let mut choice = RoundedRect::new(bounds, CornerRadii::all(12.0), theme::FIELD);
        if model.target == target {
            choice.border = Some(Border {
                width: 2.0,
                color: theme::BORDER,
            });
        }
        shapes.push(choice);
    }
    for bounds in [layout.cursor, layout.decrement, layout.increment] {
        shapes.push(RoundedRect::new(
            bounds,
            CornerRadii::all(12.0),
            theme::FIELD,
        ));
    }
    let style = |size, color| TextStyle::new(FontStack::UI, size, color);
    let target_label = |target| match target {
        Target::All => "All",
        Target::Monitor => "Monitor",
        Target::Window => "Window",
        Target::Area => "Area",
    };
    let mut text = vec![
        OverlayText::new(
            "Include cursor",
            (layout.cursor.x + 14.0, layout.cursor.y + 30.0),
            style(16.0, theme::TEXT),
        ),
        OverlayText::new(
            if model.include_cursor { "On" } else { "Off" },
            (layout.cursor.x + 172.0, layout.cursor.y + 30.0),
            style(16.0, theme::BORDER),
        ),
        OverlayText::new(
            "Delay",
            (layout.modal.x + 24.0, layout.decrement.y + 30.0),
            style(16.0, theme::TEXT),
        ),
        OverlayText::new(
            "-",
            (layout.decrement.x + 20.0, layout.decrement.y + 30.0),
            style(20.0, theme::TEXT),
        ),
        OverlayText::new(
            format!("{} s", model.delay_seconds),
            (layout.decrement.x + 70.0, layout.decrement.y + 30.0),
            style(16.0, theme::TEXT),
        ),
        OverlayText::new(
            "+",
            (layout.increment.x + 19.0, layout.increment.y + 30.0),
            style(20.0, theme::TEXT),
        ),
    ];
    for (target, bounds) in layout.targets {
        text.push(OverlayText::new(
            target_label(target),
            (bounds.x + 12.0, bounds.y + 31.0),
            style(15.0, theme::TEXT),
        ));
    }
    OverlayScene {
        shapes,
        text,
        images: vec![
            OverlayImage::new(PathBuf::from(SCREENSHOT_IMAGE), layout.image)
                .with_corner_radius(theme::PANEL_RADIUS),
        ],
        ..OverlayScene::default()
    }
}

#[cfg(test)]
mod tests {
    use super::{SCREENSHOT_IMAGE, scene};
    use crate::{
        features::{launcher::PANEL_BORDER, screenshot::model::ScreenshotModel},
        shared::ui::{Border, CornerRadii},
    };
    use std::path::PathBuf;

    #[test]
    fn scene_uses_launcher_border_without_header_copy() {
        let scene = scene(ScreenshotModel::default(), 1920, 1080);
        assert!(scene.shapes.first().is_some_and(|shape| shape.border
            == Some(Border {
                width: 2.0,
                color: PANEL_BORDER,
            })));
        assert!(!scene.text.iter().any(|text| matches!(
            text.content.as_str(),
            "Screenshot options" | "Choose local intent only. No capture will start."
        )));
        for label in [
            "All",
            "Monitor",
            "Window",
            "Area",
            "Include cursor",
            "On",
            "Delay",
            "0 s",
            "-",
            "+",
        ] {
            assert!(scene.text.iter().any(|text| text.content == label));
        }
        assert_eq!(scene.images.len(), 1);
        assert_eq!(scene.images[0].source, PathBuf::from(SCREENSHOT_IMAGE));
        assert_eq!(
            scene.shapes[0].radii,
            CornerRadii::all(super::theme::PANEL_RADIUS)
        );
        assert_eq!(scene.images[0].corner_radius, super::theme::PANEL_RADIUS);
    }
}
