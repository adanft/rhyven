use crate::features::screenshot::model::Target;
use crate::shared::ui::Rect;

pub(crate) const MODAL_WIDTH: f32 = 488.0;
pub(crate) const MODAL_HEIGHT: f32 = 368.0;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Layout {
    pub(crate) modal: Rect,
    pub(crate) targets: [(Target, Rect); 4],
    pub(crate) cursor: Rect,
    pub(crate) decrement: Rect,
    pub(crate) increment: Rect,
}

impl Layout {
    pub(crate) fn centered(width: i32, height: i32) -> Self {
        let modal = Rect::centered(
            width.max(0) as f32,
            height.max(0) as f32,
            MODAL_WIDTH,
            MODAL_HEIGHT,
        );
        let target_y = modal.y + 104.0;
        let targets = [Target::All, Target::Monitor, Target::Window, Target::Area].map(|target| {
            let index = match target {
                Target::All => 0.0,
                Target::Monitor => 1.0,
                Target::Window => 2.0,
                Target::Area => 3.0,
            };
            (
                target,
                Rect::new(modal.x + 24.0 + index * 108.0, target_y, 96.0, 52.0),
            )
        });
        Self {
            modal,
            targets,
            cursor: Rect::new(modal.x + 24.0, modal.y + 190.0, 220.0, 48.0),
            decrement: Rect::new(modal.x + 284.0, modal.y + 274.0, 52.0, 48.0),
            increment: Rect::new(modal.x + 412.0, modal.y + 274.0, 52.0, 48.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Layout;

    #[test]
    fn centered_modal_controls_do_not_overlap() {
        let layout = Layout::centered(1920, 1080);
        assert_eq!(layout.modal.x, 716.0);
        assert!(
            layout
                .targets
                .windows(2)
                .all(|pair| pair[0].1.x + pair[0].1.width <= pair[1].1.x)
        );
        assert!(layout.decrement.x + layout.decrement.width <= layout.increment.x);
    }
}
