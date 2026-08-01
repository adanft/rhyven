use super::model::ScreenshotModel;
use super::ui::layout::Layout;
use crate::runtime::overlay::OverlayEffect;

pub(crate) fn pointer_press(
    model: &mut ScreenshotModel,
    layout: Layout,
    x: i32,
    y: i32,
) -> OverlayEffect {
    let x = x as f32;
    let y = y as f32;
    if !layout.modal.contains(x, y) {
        model.dismissed = true;
        return OverlayEffect::Dismiss;
    }
    for (target, bounds) in layout.targets {
        if bounds.contains(x, y) {
            if model.target != target {
                model.target = target;
                return OverlayEffect::Redraw;
            }
            return OverlayEffect::None;
        }
    }
    if layout.cursor.contains(x, y) {
        model.include_cursor = !model.include_cursor;
        return OverlayEffect::Redraw;
    }
    if layout.decrement.contains(x, y) && model.decrement_delay() {
        return OverlayEffect::Redraw;
    }
    if layout.increment.contains(x, y) && model.increment_delay() {
        return OverlayEffect::Redraw;
    }
    OverlayEffect::None
}

pub(crate) fn escape(model: &mut ScreenshotModel) -> OverlayEffect {
    model.dismissed = true;
    OverlayEffect::Dismiss
}

#[cfg(test)]
mod tests {
    use super::{escape, pointer_press};
    use crate::features::screenshot::model::{ScreenshotModel, Target};
    use crate::features::screenshot::ui::layout::Layout;
    use crate::runtime::overlay::OverlayEffect;

    #[test]
    fn target_toggle_and_delay_controls_change_only_local_state() {
        let mut model = ScreenshotModel::default();
        let layout = Layout::centered(1920, 1080);
        let monitor = layout.targets[1].1;
        assert_eq!(
            pointer_press(&mut model, layout, monitor.x as i32, monitor.y as i32),
            OverlayEffect::Redraw
        );
        assert_eq!(model.target, Target::Monitor);
        assert_eq!(
            pointer_press(
                &mut model,
                layout,
                layout.cursor.x as i32,
                layout.cursor.y as i32
            ),
            OverlayEffect::Redraw
        );
        assert!(!model.include_cursor);
        assert_eq!(
            pointer_press(
                &mut model,
                layout,
                layout.increment.x as i32,
                layout.increment.y as i32
            ),
            OverlayEffect::Redraw
        );
        assert_eq!(model.delay_seconds, 1);
    }

    #[test]
    fn outside_and_escape_dismiss() {
        let layout = Layout::centered(800, 600);
        let mut model = ScreenshotModel::default();
        assert_eq!(
            pointer_press(&mut model, layout, 0, 0),
            OverlayEffect::Dismiss
        );
        assert!(model.dismissed);
        let mut model = ScreenshotModel::default();
        assert_eq!(escape(&mut model), OverlayEffect::Dismiss);
        assert!(model.dismissed);
    }
}
