//! Pure scale selection and logical-to-buffer dimension conversion.

pub(crate) const FRACTIONAL_SCALE_DENOMINATOR: u64 = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SurfaceScale {
    Integer(i32),
    Fractional(u32),
}

impl SurfaceScale {
    pub(crate) fn factor(self) -> f32 {
        match self {
            Self::Integer(scale) => scale.max(1) as f32,
            Self::Fractional(numerator) => {
                numerator.max(1) as f32 / FRACTIONAL_SCALE_DENOMINATOR as f32
            }
        }
    }

    pub(crate) fn buffer_scale(self) -> i32 {
        match self {
            Self::Integer(scale) => scale.max(1),
            Self::Fractional(_) => 1,
        }
    }

    pub(crate) fn physical_size(self, logical_size: i32) -> Option<i32> {
        let logical_size = u64::try_from(logical_size).ok()?;
        let numerator = match self {
            Self::Integer(scale) => u64::try_from(scale.max(1))
                .ok()?
                .checked_mul(FRACTIONAL_SCALE_DENOMINATOR)?,
            Self::Fractional(numerator) => u64::from(numerator.max(1)),
        };
        let physical_size = logical_size
            .checked_mul(numerator)?
            .checked_add(FRACTIONAL_SCALE_DENOMINATOR - 1)?
            / FRACTIONAL_SCALE_DENOMINATOR;
        i32::try_from(physical_size).ok()
    }
}

pub(crate) fn select_surface_scale(
    integer_scale: i32,
    fractional_active: bool,
    preferred_fractional_scale: u32,
) -> SurfaceScale {
    if fractional_active {
        SurfaceScale::Fractional(preferred_fractional_scale.max(1))
    } else {
        SurfaceScale::Integer(integer_scale.max(1))
    }
}

#[cfg(test)]
mod tests {
    use super::{SurfaceScale, select_surface_scale};

    #[test]
    fn selects_integer_or_fractional_scale_from_capability() {
        assert_eq!(
            select_surface_scale(2, false, 150),
            SurfaceScale::Integer(2)
        );
        assert_eq!(
            select_surface_scale(2, true, 150),
            SurfaceScale::Fractional(150)
        );
    }

    #[test]
    fn clamps_invalid_scale_values() {
        assert_eq!(select_surface_scale(0, false, 0), SurfaceScale::Integer(1));
        assert_eq!(
            select_surface_scale(2, true, 0),
            SurfaceScale::Fractional(1)
        );
    }

    #[test]
    fn fractional_scaling_uses_ceil_rounded_buffer_dimensions() {
        let scale = SurfaceScale::Fractional(150);

        assert_eq!(scale.physical_size(1), Some(2));
        assert_eq!(scale.physical_size(640), Some(800));
        assert_eq!(scale.physical_size(641), Some(802));
    }

    #[test]
    fn selects_the_correct_buffer_scale() {
        assert_eq!(SurfaceScale::Integer(2).buffer_scale(), 2);
        assert_eq!(SurfaceScale::Integer(0).buffer_scale(), 1);
        assert_eq!(SurfaceScale::Fractional(150).buffer_scale(), 1);
    }

    #[test]
    fn rejects_invalid_or_overflowing_buffer_dimensions() {
        assert_eq!(SurfaceScale::Integer(1).physical_size(-1), None);
        assert_eq!(
            SurfaceScale::Integer(i32::MAX).physical_size(i32::MAX),
            None
        );
    }
}
