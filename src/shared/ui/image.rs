use super::Rect;

/// The destination rectangle and normalized source rectangle for an image draw.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ImagePlacement {
    pub(crate) bounds: Rect,
    pub(crate) source: [f32; 4],
}

pub(crate) fn cover_placement(
    bounds: Rect,
    source_width: i32,
    source_height: i32,
) -> Option<ImagePlacement> {
    if source_width <= 0
        || source_height <= 0
        || !bounds.width.is_finite()
        || !bounds.height.is_finite()
        || bounds.width <= 0.0
        || bounds.height <= 0.0
    {
        return None;
    }

    let source_ratio = source_width as f32 / source_height as f32;
    let bounds_ratio = bounds.width / bounds.height;
    if source_ratio > bounds_ratio {
        let visible_width = bounds_ratio / source_ratio;
        Some(ImagePlacement {
            bounds,
            source: [(1.0 - visible_width) * 0.5, 0.0, visible_width, 1.0],
        })
    } else {
        let visible_height = source_ratio / bounds_ratio;
        Some(ImagePlacement {
            bounds,
            source: [0.0, (1.0 - visible_height) * 0.5, 1.0, visible_height],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_fills_bounds_and_crops_the_wider_source() {
        let bounds = Rect::new(10.0, 20.0, 100.0, 100.0);
        let placement = cover_placement(bounds, 200, 100).unwrap();

        assert_eq!(placement.bounds, bounds);
        assert_eq!(placement.source, [0.25, 0.0, 0.5, 1.0]);
    }

    #[test]
    fn cover_crops_the_taller_source_from_the_center() {
        let placement = cover_placement(Rect::new(10.0, 20.0, 100.0, 100.0), 100, 200).unwrap();

        assert_eq!(placement.bounds, Rect::new(10.0, 20.0, 100.0, 100.0));
        assert_eq!(placement.source, [0.0, 0.25, 1.0, 0.5]);
    }
}
