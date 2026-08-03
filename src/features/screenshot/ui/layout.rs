use crate::features::screenshot::model::Target;
use crate::shared::ui::{
    Rect,
    input::{InputInsets, InputLayout},
};

const MODAL_MARGIN: f32 = 16.0;
const MODAL_WIDTH: f32 = 486.0;
const PANEL_BORDER: f32 = 2.0;
const INSET: f32 = 24.0;
const CONTENT_INSET: f32 = INSET + PANEL_BORDER;
const CSS_BREAKPOINT: f32 = 523.0;
const SECTION_GAP: f32 = 24.0;
const TARGET_CARD_SIZE: f32 = 104.0;
const TARGET_GAP: f32 = 6.0;
const TARGET_ICON_SIZE: f32 = 52.0;
const TARGET_LABEL_SIZE: f32 = 16.0;
const TARGET_ICON_LABEL_GAP: f32 = 4.0;
const CONTROL_HEIGHT: f32 = 44.0;
const OPTION_GROUP_WIDTH: f32 = 205.0;
const OPTION_GAP: f32 = 24.0;
const RESPONSIVE_OPTION_WIDTH: f32 = 212.0;
const RESPONSIVE_OPTION_GAP: f32 = 8.0;
const SWITCH_WIDTH: f32 = 36.0;
const SWITCH_HEIGHT: f32 = 20.0;
const CURSOR_LABEL_WIDTH: f32 = 48.0;
const DELAY_LABEL_WIDTH: f32 = 40.0;
const LABEL_HEIGHT: f32 = 16.0;
const DELAY_ICON_SIZE: f32 = 20.0;
const DELAY_ACTION_WIDTH: f32 = 52.0;
const DELAY_VALUE_WIDTH: f32 = 24.0;
const DELAY_FIELD_WIDTH: f32 = 128.0;
const IMAGE_RATIO: f32 = 16.0 / 9.0;
const CROP_INSET_RATIO: f32 = 0.18;
const CROP_HANDLE_DIAMETER: f32 = 12.0;

#[derive(Debug, Clone, Copy)]
pub(crate) struct TargetCard {
    pub(crate) target: Target,
    pub(crate) bounds: Rect,
    pub(crate) icon_bounds: Rect,
    pub(crate) label_bounds: Rect,
}

/// Fixed visual geometry for the Area target's preview crop frame.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CropFrame {
    pub(crate) bounds: Rect,
    pub(crate) scrims: [Rect; 4],
    pub(crate) handles: [Rect; 8],
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Layout {
    pub(crate) modal: Rect,
    pub(crate) image: Rect,
    pub(crate) targets: [TargetCard; 4],
    pub(crate) cursor: Rect,
    pub(crate) cursor_label: Rect,
    pub(crate) cursor_switch: Rect,
    pub(crate) delay_label: Rect,
    pub(crate) delay: Rect,
    pub(crate) delay_decrement: Rect,
    pub(crate) delay_decrement_icon: Rect,
    pub(crate) delay_value: Rect,
    pub(crate) delay_increment: Rect,
    pub(crate) delay_increment_icon: Rect,
}

impl Layout {
    /// Returns the editable geometry reserved for the numeric delay value.
    pub(crate) const fn delay_input(self) -> InputLayout {
        InputLayout::new(self.delay_value, InputInsets::new(0.0, 0.0, 0.0, 0.0))
    }

    /// Derives a centered, proportional crop frame that remains within the preview image.
    pub(crate) fn crop_frame(self) -> CropFrame {
        let handle_diameter = CROP_HANDLE_DIAMETER
            .min(self.image.width * 0.25)
            .min(self.image.height * 0.25);
        let handle_radius = handle_diameter * 0.5;
        let inset_x = (self.image.width * CROP_INSET_RATIO)
            .max(handle_radius)
            .min(self.image.width * 0.5);
        let inset_y = (self.image.height * CROP_INSET_RATIO)
            .max(handle_radius)
            .min(self.image.height * 0.5);
        let bounds = Rect::new(
            self.image.x + inset_x,
            self.image.y + inset_y,
            self.image.width - inset_x * 2.0,
            self.image.height - inset_y * 2.0,
        );
        let right = bounds.x + bounds.width;
        let bottom = bounds.y + bounds.height;
        let center_x = bounds.x + bounds.width * 0.5;
        let center_y = bounds.y + bounds.height * 0.5;
        let handle = |center_x, center_y| {
            Rect::new(
                center_x - handle_radius,
                center_y - handle_radius,
                handle_diameter,
                handle_diameter,
            )
        };

        CropFrame {
            bounds,
            scrims: [
                Rect::new(self.image.x, self.image.y, self.image.width, inset_y),
                Rect::new(right, bounds.y, inset_x, bounds.height),
                Rect::new(self.image.x, bottom, self.image.width, inset_y),
                Rect::new(self.image.x, bounds.y, inset_x, bounds.height),
            ],
            handles: [
                handle(bounds.x, bounds.y),
                handle(center_x, bounds.y),
                handle(right, bounds.y),
                handle(right, center_y),
                handle(right, bottom),
                handle(center_x, bottom),
                handle(bounds.x, bottom),
                handle(bounds.x, center_y),
            ],
        }
    }

    pub(crate) fn centered(width: i32, height: i32) -> Self {
        let surface_width = width.max(0) as f32;
        let surface_height = height.max(0) as f32;
        let modal_width = (surface_width - MODAL_MARGIN * 2.0).clamp(0.0, MODAL_WIDTH);
        let content_width = (modal_width - CONTENT_INSET * 2.0).max(0.0);
        let responsive = surface_width < CSS_BREAKPOINT;
        let option_width = if responsive {
            content_width.min(RESPONSIVE_OPTION_WIDTH)
        } else {
            content_width.min(OPTION_GROUP_WIDTH)
        };
        let option_height = if responsive {
            CONTROL_HEIGHT * 2.0 + RESPONSIVE_OPTION_GAP
        } else {
            CONTROL_HEIGHT
        };
        let target_columns = if responsive { 2 } else { 4 };
        let target_width = (TARGET_CARD_SIZE * target_columns as f32
            + TARGET_GAP * (target_columns - 1) as f32)
            .min(content_width);
        let target_height = TARGET_CARD_SIZE * (4 / target_columns) as f32
            + TARGET_GAP * (4 / target_columns - 1) as f32;
        let fixed_height = CONTENT_INSET * 2.0 + option_height + target_height + SECTION_GAP * 2.0;
        let image_height = (content_width / IMAGE_RATIO)
            .min((surface_height - MODAL_MARGIN * 2.0 - fixed_height).max(0.0));
        let modal_height = fixed_height + image_height;
        let modal = Rect::centered(surface_width, surface_height, modal_width, modal_height);
        let content_x = modal.x + CONTENT_INSET;
        let image = Rect::new(
            content_x,
            modal.y + CONTENT_INSET,
            content_width,
            image_height,
        );
        let options_y = image.y + image.height + SECTION_GAP;
        let options_x = content_x
            + (content_width
                - if responsive {
                    option_width
                } else {
                    content_width
                })
                * 0.5;
        let cursor = Rect::new(options_x, options_y, option_width, CONTROL_HEIGHT);
        let delay_y = if responsive {
            options_y + CONTROL_HEIGHT + RESPONSIVE_OPTION_GAP
        } else {
            options_y
        };
        let delay_x = if responsive {
            options_x
        } else {
            options_x + option_width + OPTION_GAP
        };
        let delay_group = Rect::new(delay_x, delay_y, option_width, CONTROL_HEIGHT);
        let target_y = options_y + option_height + SECTION_GAP;
        let target_x = content_x + (content_width - target_width) * 0.5;
        let delay_width = DELAY_FIELD_WIDTH.min((delay_group.width - DELAY_LABEL_WIDTH).max(0.0));
        let delay = Rect::new(
            delay_group.x + (delay_group.width - delay_width),
            delay_group.y,
            delay_width,
            CONTROL_HEIGHT,
        );
        let delay_action_width =
            DELAY_ACTION_WIDTH.min((delay.width - DELAY_VALUE_WIDTH).max(0.0) * 0.5);
        let delay_value_width = (delay.width - delay_action_width * 2.0).max(0.0);
        let delay_decrement = Rect::new(delay.x, delay.y, delay_action_width, delay.height);
        let delay_value = Rect::new(
            delay.x + delay_action_width,
            delay.y + (delay.height - LABEL_HEIGHT) * 0.5,
            delay_value_width,
            LABEL_HEIGHT,
        );
        let delay_increment = Rect::new(
            delay_value.x + delay_value.width,
            delay.y,
            delay_action_width,
            delay.height,
        );
        let targets = [Target::All, Target::Monitor, Target::Window, Target::Area].map(|target| {
            let index = target_index(target);
            let column = index % target_columns;
            let row = index / target_columns;
            let bounds = Rect::new(
                target_x + column as f32 * (TARGET_CARD_SIZE + TARGET_GAP),
                target_y + row as f32 * (TARGET_CARD_SIZE + TARGET_GAP),
                TARGET_CARD_SIZE.min(target_width),
                TARGET_CARD_SIZE,
            );
            let icon_size = TARGET_ICON_SIZE.min(bounds.width);
            let content_height = icon_size + TARGET_ICON_LABEL_GAP + TARGET_LABEL_SIZE;
            let content_y = bounds.y + (bounds.height - content_height).max(0.0) * 0.5;
            TargetCard {
                target,
                bounds,
                icon_bounds: Rect::new(
                    bounds.x + (bounds.width - icon_size) * 0.5,
                    content_y,
                    icon_size,
                    icon_size,
                ),
                label_bounds: Rect::new(
                    bounds.x,
                    content_y + icon_size + TARGET_ICON_LABEL_GAP,
                    bounds.width,
                    TARGET_LABEL_SIZE,
                ),
            }
        });
        let switch_width = SWITCH_WIDTH.min(cursor.width);
        let switch_height = SWITCH_HEIGHT.min(cursor.height).min(switch_width);
        Self {
            modal,
            image,
            targets,
            cursor,
            cursor_label: Rect::new(
                cursor.x,
                cursor.y + (cursor.height - LABEL_HEIGHT) * 0.5,
                CURSOR_LABEL_WIDTH.min((cursor.width - switch_width).max(0.0)),
                LABEL_HEIGHT,
            ),
            cursor_switch: Rect::new(
                cursor.x + cursor.width - switch_width,
                cursor.y + (cursor.height - switch_height) * 0.5,
                switch_width,
                switch_height,
            ),
            delay_label: Rect::new(
                delay_group.x,
                delay_group.y + (CONTROL_HEIGHT - LABEL_HEIGHT) * 0.5,
                DELAY_LABEL_WIDTH.min((delay_group.width - delay.width).max(0.0)),
                LABEL_HEIGHT,
            ),
            delay,
            delay_decrement,
            delay_decrement_icon: centered_icon(Rect::new(
                delay.x,
                delay.y,
                delay.height,
                delay.height,
            )),
            delay_value,
            delay_increment,
            delay_increment_icon: centered_icon(Rect::new(
                delay.x + delay.width - delay.height,
                delay.y,
                delay.height,
                delay.height,
            )),
        }
    }
}

const fn target_index(target: Target) -> usize {
    match target {
        Target::All => 0,
        Target::Monitor => 1,
        Target::Window => 2,
        Target::Area => 3,
    }
}

fn centered_icon(bounds: Rect) -> Rect {
    let size = DELAY_ICON_SIZE.min(bounds.width).min(bounds.height);
    Rect::new(
        bounds.x + (bounds.width - size) * 0.5,
        bounds.y + (bounds.height - size) * 0.5,
        size,
        size,
    )
}

#[cfg(test)]
mod tests {
    use super::{
        CONTENT_INSET, DELAY_VALUE_WIDTH, Layout, OPTION_GAP, SECTION_GAP, TARGET_CARD_SIZE,
        TARGET_GAP,
    };
    use crate::shared::ui::Rect;

    fn contains_rect(container: Rect, rect: Rect) -> bool {
        rect.x >= container.x
            && rect.y >= container.y
            && rect.x + rect.width <= container.x + container.width
            && rect.y + rect.height <= container.y + container.height
    }

    #[test]
    fn full_layout_uses_the_css_box_model_and_source_order() {
        let layout = Layout::centered(1920, 1080);
        assert_eq!(layout.modal.width, 486.0);
        assert_eq!(layout.image.width, 434.0);
        assert_eq!(layout.modal.x + CONTENT_INSET, layout.image.x);
        assert_eq!(layout.image.y - layout.modal.y, CONTENT_INSET);
        assert_eq!(layout.cursor.width, 205.0);
        assert_eq!(
            layout.delay_label.x - (layout.cursor.x + layout.cursor.width),
            OPTION_GAP
        );
        assert_eq!(layout.cursor.width + OPTION_GAP + 205.0, layout.image.width);
        assert_eq!(layout.delay.width, 128.0);
        assert_eq!(layout.delay_decrement.width, 52.0);
        assert_eq!(layout.delay_value.width, DELAY_VALUE_WIDTH);
        assert_eq!(layout.delay_increment.width, 52.0);
        assert_eq!(layout.delay_input().bounds, layout.delay_value);
        assert_eq!(
            layout.delay.x + layout.delay.width,
            layout.delay_label.x + 205.0
        );
        assert_eq!(layout.delay_decrement_icon.width, 20.0);
        assert_eq!(layout.delay_decrement_icon.height, 20.0);
        assert_eq!(layout.delay_decrement_icon.x, layout.delay.x + 12.0);
        assert_eq!(layout.delay_decrement_icon.y, layout.delay.y + 12.0);
        assert_eq!(layout.delay_increment_icon.width, 20.0);
        assert_eq!(layout.delay_increment_icon.height, 20.0);
        assert_eq!(layout.delay_increment_icon.x, layout.delay.x + 96.0);
        assert_eq!(layout.delay_increment_icon.y, layout.delay.y + 12.0);
        assert_eq!(TARGET_GAP, 6.0);
        assert_eq!(
            layout.targets[1].bounds.x - (layout.targets[0].bounds.x + TARGET_CARD_SIZE),
            TARGET_GAP
        );
        assert_eq!(layout.cursor.y, layout.delay.y);
        assert_eq!(
            layout.image.y + layout.image.height + SECTION_GAP,
            layout.cursor.y
        );
        assert_eq!(
            layout.cursor.y + layout.cursor.height + SECTION_GAP,
            layout.targets[0].bounds.y
        );
        assert!(
            layout.targets[3].bounds.x + layout.targets[3].bounds.width
                <= layout.image.x + layout.image.width
        );
    }

    #[test]
    fn responsive_layout_stacks_options_and_uses_two_card_rows() {
        let layout = Layout::centered(500, 900);
        assert_eq!(layout.image.width, layout.modal.width - CONTENT_INSET * 2.0);
        assert_eq!(layout.cursor.width, 212.0);
        assert_eq!(layout.delay_label.x, layout.cursor_label.x);
        assert_eq!(
            layout.delay.y - (layout.cursor.y + layout.cursor.height),
            8.0
        );
        assert_eq!(
            layout.targets[1].bounds.x - (layout.targets[0].bounds.x + TARGET_CARD_SIZE),
            TARGET_GAP
        );
        assert_eq!(
            layout.targets[2].bounds.y - (layout.targets[0].bounds.y + TARGET_CARD_SIZE),
            TARGET_GAP
        );
        assert_eq!(layout.targets[0].bounds.width, TARGET_CARD_SIZE);
        assert_eq!(TARGET_GAP, 6.0);
    }

    #[test]
    fn crop_frame_is_contained_and_has_eight_preview_handles() {
        let layout = Layout::centered(1280, 720);
        let crop = layout.crop_frame();

        assert!(contains_rect(layout.image, crop.bounds));
        assert!(
            crop.handles
                .iter()
                .all(|handle| contains_rect(layout.image, *handle))
        );
        assert_eq!(crop.handles.len(), 8);
        assert_eq!(crop.handles[0].y, crop.handles[1].y);
        assert_eq!(crop.handles[2].x, crop.handles[3].x);
        assert_eq!(crop.handles[4].y, crop.handles[5].y);
        assert_eq!(crop.handles[6].x, crop.handles[7].x);
    }
}
