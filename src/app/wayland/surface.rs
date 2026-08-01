//! Layer-surface, wl_surface, frame, and fractional-scale listener definitions.

use super::*;

pub(crate) static LAYER_LISTENER: LayerListener = LayerListener {
    configure: layer_configure,
    closed: layer_closed,
};

pub(crate) static SURFACE_LISTENER: SurfaceListener = SurfaceListener {
    enter: surface_enter,
    leave: surface_leave,
};

pub(crate) static FRAME_LISTENER: CallbackListener = CallbackListener { done: frame_done };

pub(crate) static FRACTIONAL_SCALE_LISTENER: FractionalScaleListener = FractionalScaleListener {
    preferred_scale: fractional_scale_preferred_scale,
};

#[cfg(test)]
mod tests {
    use super::{
        FractionalProxyTransition, SurfaceScale, fractional_proxy_transition, select_surface_scale,
    };

    #[test]
    fn physical_size_rounds_fractional_buffers_up() {
        let scale = SurfaceScale::Fractional(150);

        assert_eq!(scale.physical_size(1), Some(2));
        assert_eq!(scale.physical_size(640), Some(800));
        assert_eq!(scale.physical_size(641), Some(802));
    }

    #[test]
    fn scale_selection_uses_fractional_only_with_active_proxies() {
        assert_eq!(
            select_surface_scale(2, true, 180),
            SurfaceScale::Fractional(180)
        );
        assert_eq!(
            select_surface_scale(2, false, 180),
            SurfaceScale::Integer(2)
        );
    }

    #[test]
    fn fractional_proxy_transitions_cover_availability_churn() {
        assert_eq!(
            fractional_proxy_transition(true, false, false),
            FractionalProxyTransition::Create
        );
        assert_eq!(
            fractional_proxy_transition(true, true, true),
            FractionalProxyTransition::Keep
        );
        assert_eq!(
            fractional_proxy_transition(false, true, true),
            FractionalProxyTransition::Destroy
        );
        assert_eq!(
            fractional_proxy_transition(true, true, false),
            FractionalProxyTransition::Destroy
        );
    }
}
