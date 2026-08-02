use crate::features::screenshot::model::Target;
use crate::shared::ui::Rect;

const MAX_MODAL_WIDTH: f32 = 560.0;
const MODAL_MARGIN: f32 = 16.0;
const INSET: f32 = 24.0;
const TARGET_HEIGHT: f32 = 44.0;
const CONTROL_HEIGHT: f32 = 44.0;
const GAP: f32 = 12.0;
const IMAGE_RATIO: f32 = 16.0 / 9.0;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Layout {
    pub(crate) modal: Rect,
    pub(crate) image: Rect,
    pub(crate) targets: [(Target, Rect); 4],
    pub(crate) cursor: Rect,
    pub(crate) decrement: Rect,
    pub(crate) increment: Rect,
}

impl Layout {
    pub(crate) fn centered(width: i32, height: i32) -> Self {
        let surface_width = width.max(0) as f32;
        let surface_height = height.max(0) as f32;
        let modal_width = (surface_width - MODAL_MARGIN * 2.0).clamp(0.0, MAX_MODAL_WIDTH);
        let content_width = (modal_width - INSET * 2.0).max(0.0);
        let fixed_height = INSET * 2.0 + TARGET_HEIGHT + CONTROL_HEIGHT * 2.0 + GAP * 3.0;
        let image_height = (content_width / IMAGE_RATIO)
            .min((surface_height - MODAL_MARGIN * 2.0 - fixed_height).max(0.0));
        let modal_height = fixed_height + image_height;
        let modal = Rect::centered(surface_width, surface_height, modal_width, modal_height);
        let image_width = image_height * IMAGE_RATIO;
        let image = Rect::new(
            modal.x + INSET + (content_width - image_width) * 0.5,
            modal.y + INSET,
            image_width,
            image_height,
        );
        let target_y = image.y + image.height + GAP;
        let target_width = ((content_width - GAP * 3.0) / 4.0).max(0.0);
        let action_gap = GAP.min(content_width);
        let action_width = ((content_width - action_gap) * 0.5).min(44.0);
        let action_x = modal.x + INSET + content_width - action_width * 2.0 - action_gap;
        let delay_y = target_y + TARGET_HEIGHT + GAP * 2.0 + CONTROL_HEIGHT;
        let targets = [Target::All, Target::Monitor, Target::Window, Target::Area].map(|target| {
            let index = match target {
                Target::All => 0.0,
                Target::Monitor => 1.0,
                Target::Window => 2.0,
                Target::Area => 3.0,
            };
            (
                target,
                Rect::new(
                    modal.x + INSET + index * (target_width + GAP),
                    target_y,
                    target_width,
                    TARGET_HEIGHT,
                ),
            )
        });
        Self {
            modal,
            image,
            targets,
            cursor: Rect::new(
                modal.x + INSET,
                target_y + TARGET_HEIGHT + GAP,
                content_width,
                CONTROL_HEIGHT,
            ),
            decrement: Rect::new(action_x, delay_y, action_width, CONTROL_HEIGHT),
            increment: Rect::new(
                action_x + action_width + action_gap,
                delay_y,
                action_width,
                CONTROL_HEIGHT,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Layout;

    #[test]
    fn centered_modal_controls_do_not_overlap() {
        let layout = Layout::centered(1920, 1080);
        assert_eq!(layout.modal.x, 680.0);
        assert!(
            layout
                .targets
                .windows(2)
                .all(|pair| pair[0].1.x + pair[0].1.width <= pair[1].1.x)
        );
        assert!(layout.decrement.x + layout.decrement.width <= layout.increment.x);
    }

    #[test]
    fn screenshot_image_remains_sixteen_by_nine_and_above_controls() {
        let layout = Layout::centered(600, 400);
        assert_eq!(layout.image.width / layout.image.height, 16.0 / 9.0);
        assert!(layout.image.y + layout.image.height <= layout.targets[0].1.y);
        assert!(layout.targets[0].1.y + layout.targets[0].1.height <= layout.cursor.y);
        assert!(layout.cursor.y + layout.cursor.height <= layout.decrement.y);
        assert!(
            layout.decrement.y + layout.decrement.height <= layout.modal.y + layout.modal.height
        );
    }

    #[test]
    fn narrow_layout_keeps_delay_controls_separate() {
        let layout = Layout::centered(100, 600);
        assert!(layout.decrement.x + layout.decrement.width <= layout.increment.x);
    }
}
