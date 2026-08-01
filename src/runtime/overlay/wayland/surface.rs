//! Configure and scale value rules shared by overlays.

const FRACTIONAL_SCALE_DENOMINATOR: u64 = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SurfaceScale {
    Integer(i32),
    Fractional(u32),
}

impl SurfaceScale {
    pub(crate) fn factor(self) -> f32 {
        match self {
            Self::Integer(scale) => scale.max(1) as f32,
            Self::Fractional(scale) => scale.max(1) as f32 / FRACTIONAL_SCALE_DENOMINATOR as f32,
        }
    }

    pub(crate) fn physical_size(self, logical: i32) -> Option<i32> {
        let logical = u64::try_from(logical).ok()?;
        let numerator = match self {
            Self::Integer(scale) => u64::try_from(scale.max(1))
                .ok()?
                .checked_mul(FRACTIONAL_SCALE_DENOMINATOR)?,
            Self::Fractional(scale) => u64::from(scale.max(1)),
        };
        i32::try_from(
            logical
                .checked_mul(numerator)?
                .div_ceil(FRACTIONAL_SCALE_DENOMINATOR),
        )
        .ok()
    }
}

pub(crate) fn select_surface_scale(
    integer: i32,
    fractional_active: bool,
    preferred: u32,
) -> SurfaceScale {
    if fractional_active {
        SurfaceScale::Fractional(preferred.max(1))
    } else {
        SurfaceScale::Integer(integer.max(1))
    }
}

#[cfg(test)]
mod tests {
    use super::{SurfaceScale, select_surface_scale};

    #[test]
    fn fractional_scaling_rounds_buffers_up() {
        assert_eq!(SurfaceScale::Fractional(150).physical_size(641), Some(802));
        assert_eq!(
            select_surface_scale(2, false, 150),
            SurfaceScale::Integer(2)
        );
    }
}
