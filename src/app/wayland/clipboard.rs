//! Clipboard data-device, offer, and source listener definitions.

use super::*;

pub(crate) static DATA_DEVICE_LISTENER: DataDeviceListener = DataDeviceListener {
    data_offer: data_device_offer,
    enter: data_device_enter,
    leave: data_device_leave,
    motion: data_device_motion,
    drop: data_device_drop,
    selection: data_device_selection,
};

pub(crate) static DATA_OFFER_LISTENER: DataOfferListener = DataOfferListener {
    offer: data_offer_mime,
};

pub(crate) static DATA_SOURCE_LISTENER: DataSourceListener = DataSourceListener {
    target: data_source_target,
    send: data_source_send,
    cancelled: data_source_cancelled,
};
