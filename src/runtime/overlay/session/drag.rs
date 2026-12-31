//! Dragging, out of this surface and onto it.
//!
//! A drag is a clipboard that follows the pointer: the same sources and offers, the same pipes, and
//! a feature that says at every step whether what is under the pointer would take it. The feature
//! never sees a proxy. It is told where the pointer is and what it carries, and answers with the
//! format it wants.
//!
//! Moving or copying is left to whoever receives. Files are named, not handed over, so a source has
//! nothing to delete once it is told that the drag is over.

use super::{
    ClipboardContent, ClipboardSource, ClipboardTransfer, OverlayClipboardCompletion,
    OverlayFeature, OverlaySession, TransferKind, app_from_data,
};
use crate::platform::wayland::{
    WL_DND_ACTION_COPY, WL_DND_ACTION_MOVE, data_device_start_drag, data_offer_accept,
    data_offer_destroy, data_offer_finish, data_offer_set_actions, data_source_destroy,
    data_source_set_actions, wl_data_device, wl_data_offer, wl_data_source, wl_surface,
};
use std::ffi::{CStr, c_void};
use std::ptr;

/// Since this version a drag says how it ended. Before it, one cannot be started without never
/// knowing when to let its source go.
pub(super) const DRAG_VERSION: u32 = 3;

/// Something being dragged over the surface.
pub(crate) struct DragOver<'a> {
    /// In logical surface coordinates.
    pub(crate) point: (f32, f32),
    /// Whether it can be had in a format.
    pub(crate) holds: &'a dyn Fn(&CStr) -> bool,
    /// Whether whoever it comes from lets it be moved, and not only copied.
    pub(crate) may_move: bool,
}

/// This session's side of every drag it is part of.
pub(super) struct Drag {
    /// What is over the surface now, among the session's offers.
    pub(super) offer: *mut wl_data_offer,
    serial: u32,
    accepted: Option<&'static CStr>,
    /// Let go here, and still being read. The compositor says it left right after it says so.
    dropped: *mut wl_data_offer,
    /// What was dragged out of this surface.
    pub(super) source: Option<ClipboardSource>,
    /// The press a drag can still be started from.
    press: Option<u32>,
}

impl Drag {
    pub(super) const fn idle() -> Self {
        Self {
            offer: ptr::null_mut(),
            serial: 0,
            accepted: None,
            dropped: ptr::null_mut(),
            source: None,
            press: None,
        }
    }

    pub(super) const fn pressed(&mut self, serial: u32) {
        self.press = Some(serial);
    }

    pub(super) const fn released(&mut self) {
        self.press = None;
    }
}

impl<F: OverlayFeature> OverlaySession<F> {
    /// Starts dragging `content` from the press being held. The feature is told when it is over,
    /// which is at once if it could not be started.
    pub(super) fn start_drag(&mut self, content: ClipboardContent) {
        if !self.try_start_drag(content) {
            self.drag_ended();
        }
    }

    fn try_start_drag(&mut self, content: ClipboardContent) -> bool {
        let Some(serial) = self.drag.press.take() else {
            return false;
        };
        if self.drag.source.is_some()
            || !content.fits()
            || self.data_device.is_null()
            || self.data_device_version < DRAG_VERSION
        {
            return false;
        }
        let Some(source) = self.create_source(&content) else {
            return false;
        };
        // SAFETY: the source is live and new, and takes its actions before it is used. The device,
        // the surface and the serial of the press belong to this session's seat. No icon: what is
        // dragged is drawn by the feature while it is over it.
        unsafe {
            data_source_set_actions(source, WL_DND_ACTION_COPY | WL_DND_ACTION_MOVE);
            data_device_start_drag(self.data_device, source, self.surface, serial);
        }
        self.drag.source = Some(ClipboardSource {
            proxy: source,
            content,
            offered: false,
        });
        true
    }

    fn drag_ended(&mut self) {
        let effect = self.feature.drag_ended();
        self.apply_effect(effect);
    }

    /// Lets go of a drag's source once it has nothing left to be asked for. False when `source` is
    /// not that.
    pub(super) fn end_drag_source(&mut self, source: *mut wl_data_source) -> bool {
        let Some(ended) = self.drag.source.take_if(|entry| entry.proxy == source) else {
            return false;
        };
        // SAFETY: the source is owned here and destroyed once.
        unsafe { data_source_destroy(ended.proxy) };
        self.drag_ended();
        true
    }

    fn drag_moved(&mut self, x: i32, y: i32) {
        let offer = self.drag.offer;
        let Some(entry) = self
            .clipboard_offers
            .iter()
            .find(|entry| entry.proxy == offer)
        else {
            return;
        };
        let (effect, format) = self.feature.drag_moved(&DragOver {
            // Wayland's fixed point, rounded down like every other pointer position here.
            point: ((x >> 8) as f32, (y >> 8) as f32),
            holds: &|format| entry.formats.has(format),
            may_move: entry.source_actions & WL_DND_ACTION_MOVE != 0,
        });
        let format = format.filter(|format| entry.formats.has(format));
        if format != self.drag.accepted {
            self.drag.accepted = format;
            // SAFETY: the offer is live while it is over the surface, and the format is static.
            unsafe {
                data_offer_accept(
                    offer,
                    self.drag.serial,
                    format.map_or(ptr::null(), CStr::as_ptr),
                );
            }
        }
        self.apply_effect(effect);
    }

    fn drag_left(&mut self) {
        let offer = std::mem::replace(&mut self.drag.offer, ptr::null_mut());
        self.drag.accepted = None;
        // Null as well right after a drop, whose offer is kept until it has been read.
        if offer.is_null() {
            return;
        }
        let effect = self.feature.drag_left();
        self.apply_effect(effect);
        if offer != self.selection_offer {
            self.destroy_offer(offer);
        }
    }

    fn drag_dropped(&mut self) {
        let offer = std::mem::replace(&mut self.drag.offer, ptr::null_mut());
        let accepted = self.drag.accepted.take();
        if offer.is_null() {
            return;
        }
        let effect = self.feature.drag_released();
        self.apply_effect(effect);
        // Whatever was being read before makes room: this was asked for last.
        self.abandon_read();
        let Some(read) = accepted.and_then(|format| self.receive(offer, format, false)) else {
            self.destroy_offer(offer);
            self.complete_drop(None);
            return;
        };
        self.drag.dropped = offer;
        self.clipboard_read = Some(ClipboardTransfer {
            generation: self.feature.paste_generation(),
            read,
            kind: TransferKind::Drop,
        });
    }

    fn complete_drop(&mut self, bytes: Option<Vec<u8>>) {
        let completion = OverlayClipboardCompletion::Dropped(bytes);
        let effect = self.feature.clipboard_completed(completion);
        self.apply_effect(effect);
    }

    /// What was dropped here has been read, or could not be.
    pub(super) fn end_drop(&mut self, bytes: Option<Vec<u8>>) {
        let offer = std::mem::replace(&mut self.drag.dropped, ptr::null_mut());
        // Finishing before an action was settled is a protocol error, and so is doing it in a
        // version that has none.
        let settled = self
            .clipboard_offers
            .iter()
            .any(|entry| entry.proxy == offer && entry.action != 0);
        if bytes.is_some() && settled && !offer.is_null() {
            // SAFETY: the offer is live, was accepted and dropped, and has been read.
            unsafe { data_offer_finish(offer) };
        }
        self.destroy_offer(offer);
        self.complete_drop(bytes);
    }

    /// Tells the feature that no drag is left, its own or another's.
    pub(super) fn drag_lost(&mut self) {
        let effect = self.feature.drag_left();
        self.apply_effect(effect);
        self.drag_ended();
    }
}

impl<F> OverlaySession<F> {
    /// Forgets every drag, when the seat or the global they came from goes.
    pub(super) fn destroy_drag(&mut self) {
        let drag = std::mem::replace(&mut self.drag, Drag::idle());
        if let Some(source) = drag.source {
            // SAFETY: owned here and destroyed once.
            unsafe { data_source_destroy(source.proxy) };
        }
    }

    pub(super) fn destroy_offer(&mut self, offer: *mut wl_data_offer) {
        let known = self
            .clipboard_offers
            .iter()
            .position(|entry| !offer.is_null() && entry.proxy == offer);
        if let Some(index) = known {
            let offer = self.clipboard_offers.swap_remove(index);
            // SAFETY: owned here and destroyed once.
            unsafe { data_offer_destroy(offer.proxy) };
        }
    }
}

pub(super) unsafe extern "C" fn enter<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_data_device,
    serial: u32,
    _: *mut wl_surface,
    x: i32,
    y: i32,
    offer: *mut wl_data_offer,
) {
    let Some(session) = (unsafe { app_from_data::<F>(data) }) else {
        return;
    };
    session.drag.offer = offer;
    session.drag.serial = serial;
    session.drag.accepted = None;
    if offer.is_null() {
        return;
    }
    if session.data_device_version >= DRAG_VERSION {
        let actions = WL_DND_ACTION_COPY | WL_DND_ACTION_MOVE;
        // SAFETY: the offer was just introduced by this device, whose version has the request.
        unsafe { data_offer_set_actions(offer, actions, WL_DND_ACTION_MOVE) };
    }
    session.drag_moved(x, y);
}

pub(super) unsafe extern "C" fn leave<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_data_device,
) {
    if let Some(session) = unsafe { app_from_data::<F>(data) } {
        session.drag_left();
    }
}

pub(super) unsafe extern "C" fn motion<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_data_device,
    _: u32,
    x: i32,
    y: i32,
) {
    if let Some(session) = unsafe { app_from_data::<F>(data) } {
        session.drag_moved(x, y);
    }
}

pub(super) unsafe extern "C" fn dropped<F: OverlayFeature>(
    data: *mut c_void,
    _: *mut wl_data_device,
) {
    if let Some(session) = unsafe { app_from_data::<F>(data) } {
        session.drag_dropped();
    }
}

pub(super) unsafe extern "C" fn offered_actions<F: OverlayFeature>(
    data: *mut c_void,
    offer: *mut wl_data_offer,
    actions: u32,
) {
    if let Some(session) = unsafe { app_from_data::<F>(data) } {
        let mut offers = session.clipboard_offers.iter_mut();
        if let Some(entry) = offers.find(|entry| entry.proxy == offer) {
            entry.source_actions = actions;
        }
    }
}

pub(super) unsafe extern "C" fn settled_action<F: OverlayFeature>(
    data: *mut c_void,
    offer: *mut wl_data_offer,
    action: u32,
) {
    if let Some(session) = unsafe { app_from_data::<F>(data) } {
        let mut offers = session.clipboard_offers.iter_mut();
        if let Some(entry) = offers.find(|entry| entry.proxy == offer) {
            entry.action = action;
        }
    }
}

pub(super) unsafe extern "C" fn finished<F: OverlayFeature>(
    data: *mut c_void,
    source: *mut wl_data_source,
) {
    if let Some(session) = unsafe { app_from_data::<F>(data) } {
        session.end_drag_source(source);
    }
}

/// Dropped somewhere, which is not yet read there.
pub(super) unsafe extern "C" fn drop_performed(_: *mut c_void, _: *mut wl_data_source) {}

/// Which action it would be, for a cursor the compositor already draws.
pub(super) unsafe extern "C" fn source_action(_: *mut c_void, _: *mut wl_data_source, _: u32) {}
