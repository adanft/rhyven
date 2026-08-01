use super::model::{ScreenshotModel, Target};
use super::ui::{layout::Layout, theme};
use crate::runtime::overlay::{OverlayScene, OverlayText};
use crate::shared::ui::{Border, CornerRadii, FontStack, RoundedRect, TextStyle};

pub(crate) fn scene(model: ScreenshotModel, width: i32, height: i32) -> OverlayScene {
    let layout = Layout::centered(width, height);
    let mut panel = RoundedRect::new(layout.modal, CornerRadii::all(18.0), theme::PANEL);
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
        OverlayText {
            content: "Screenshot options".into(),
            baseline: (layout.modal.x + 24.0, layout.modal.y + 42.0),
            style: style(22.0, theme::TEXT),
        },
        OverlayText {
            content: "Choose local intent only. No capture will start.".into(),
            baseline: (layout.modal.x + 24.0, layout.modal.y + 70.0),
            style: style(15.0, theme::MUTED),
        },
        OverlayText {
            content: "Include cursor".into(),
            baseline: (layout.cursor.x + 14.0, layout.cursor.y + 30.0),
            style: style(16.0, theme::TEXT),
        },
        OverlayText {
            content: if model.include_cursor { "On" } else { "Off" }.into(),
            baseline: (layout.cursor.x + 172.0, layout.cursor.y + 30.0),
            style: style(16.0, theme::BORDER),
        },
        OverlayText {
            content: "Delay".into(),
            baseline: (layout.modal.x + 24.0, layout.decrement.y + 30.0),
            style: style(16.0, theme::TEXT),
        },
        OverlayText {
            content: "-".into(),
            baseline: (layout.decrement.x + 20.0, layout.decrement.y + 30.0),
            style: style(20.0, theme::TEXT),
        },
        OverlayText {
            content: format!("{} s", model.delay_seconds),
            baseline: (layout.decrement.x + 70.0, layout.decrement.y + 30.0),
            style: style(16.0, theme::TEXT),
        },
        OverlayText {
            content: "+".into(),
            baseline: (layout.increment.x + 19.0, layout.increment.y + 30.0),
            style: style(20.0, theme::TEXT),
        },
    ];
    for (target, bounds) in layout.targets {
        text.push(OverlayText {
            content: target_label(target).into(),
            baseline: (bounds.x + 12.0, bounds.y + 31.0),
            style: style(15.0, theme::TEXT),
        });
    }
    OverlayScene { shapes, text }
}

#[cfg(test)]
mod tests {
    use super::scene;
    use crate::features::screenshot::model::ScreenshotModel;

    #[test]
    fn scene_describes_local_intent_without_an_action_control() {
        let scene = scene(ScreenshotModel::default(), 1920, 1080);
        assert!(
            scene
                .text
                .iter()
                .any(|text| text.content.contains("No capture"))
        );
        assert!(
            !scene
                .text
                .iter()
                .any(|text| text.content.contains("Capture"))
        );
    }
}
