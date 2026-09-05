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
    fn a_surface_sized_rectangle_shows_the_same_region_oversized_bounds_did() {
        // Two ways to cover an output with a picture that does not share its proportions: give
        // the whole surface and let this crop the source, or give a rectangle grown to the
        // picture's own proportions and let the surface clip what hangs over.
        //
        // They are the same region, and this is why only one of them is done. A 1920x1080
        // picture covering a 1440x2560 output grows to 4551 wide, of which the output shows
        // 1440 — the same 31.6% of the source this crops to.
        let placement = cover_placement(Rect::new(0.0, 0.0, 1440.0, 2560.0), 1920, 1080)
            .expect("a covered placement");

        let shown = 1440.0 / (1920.0 * (2560.0 / 1080.0));
        assert!(
            (placement.source[2] - shown).abs() < 0.0001,
            "shows {} of the width where clipping showed {shown}",
            placement.source[2]
        );
        // Centered, so the same middle of the picture is kept either way.
        assert!((placement.source[0] - (1.0 - shown) * 0.5).abs() < 0.0001);
        // And the whole height, since the output is the taller of the two shapes.
        assert_eq!(placement.source[1], 0.0);
        assert_eq!(placement.source[3], 1.0);
    }

    #[test]
    fn a_picture_taller_than_its_output_is_cropped_the_other_way() {
        let placement = cover_placement(Rect::new(0.0, 0.0, 1920.0, 1080.0), 1440, 2560)
            .expect("a covered placement");

        assert_eq!(placement.source[0], 0.0);
        assert_eq!(placement.source[2], 1.0);
        let shown = 1080.0 / (2560.0 * (1920.0 / 1440.0));
        assert!((placement.source[3] - shown).abs() < 0.0001);
    }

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
