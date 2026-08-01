//! Clipboard transfer state and selection authorization policy.

use super::wayland::DATA_SOURCE_LISTENER;
use super::*;
use crate::platform::wayland::{wl_data_offer, wl_data_source};
use crate::shared::ui::EditAction;
use std::ffi::CStr;

pub(super) const CLIPBOARD_LIMIT: usize = 1_048_576;
pub(super) const MAX_RETIRED_CLIPBOARD_SOURCES: usize = 8;
pub(super) const MAX_CLIPBOARD_WRITES: usize = 8;

pub(super) struct ClipboardOffer {
    pub(super) proxy: *mut wl_data_offer,
    pub(super) utf8: bool,
    pub(super) plain: bool,
}

pub(super) struct ClipboardSource {
    pub(super) proxy: *mut wl_data_source,
    pub(super) text: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SelectionSerial {
    Keyboard(u32),
    Pointer(u32),
}

impl SelectionSerial {
    pub(super) fn value(self) -> u32 {
        match self {
            Self::Keyboard(serial) | Self::Pointer(serial) => serial,
        }
    }
}

pub(super) fn preferred_clipboard_mime(offer: &ClipboardOffer) -> Option<&'static CStr> {
    if offer.utf8 {
        Some(c"text/plain;charset=utf-8")
    } else if offer.plain {
        Some(c"text/plain")
    } else {
        None
    }
}

impl App {
    pub(super) fn copy_selection(&mut self, cut: bool) -> bool {
        let Some(serial) = self.selection_serial.map(SelectionSerial::value) else {
            return false;
        };
        let Some(selected) = self.query.selected_text() else {
            return false;
        };
        let end = selected.len().min(CLIPBOARD_LIMIT);
        let end = selected.floor_char_boundary(end);
        if end == 0 || self.data_device_manager.is_null() || self.data_device.is_null() {
            return false;
        }
        if self.clipboard_source.is_some()
            && self.retired_clipboard_sources.len() >= MAX_RETIRED_CLIPBOARD_SOURCES
        {
            eprintln!("wayface: too many retired clipboard sources");
            return false;
        }
        let selected = selected.as_bytes()[..end].to_vec();
        // SAFETY: The manager and device are live for the active seat and this source is owned here.
        let source = unsafe { data_device_manager_create_data_source(self.data_device_manager) };
        if source.is_null()
            // SAFETY: The app owns the just-created source until cancelled or teardown.
            || unsafe { add_listener(source.cast(), &DATA_SOURCE_LISTENER, (self as *mut Self).cast()) }.is_err()
        {
            // SAFETY: A null proxy is harmless; a listener-less new proxy is locally owned.
            unsafe { proxy_destroy(source.cast()) };
            return false;
        }
        // SAFETY: The source is live and advertises exactly the MIME types handled by `data_source_send`.
        unsafe {
            data_source_offer(source, c"text/plain;charset=utf-8".as_ptr());
            data_source_offer(source, c"text/plain".as_ptr());
            data_device_set_selection(self.data_device, source, serial);
        }
        self.replace_clipboard_source(ClipboardSource {
            proxy: source,
            text: selected,
        });
        if cut {
            self.query.apply(EditAction::Delete { by_word: false })
        } else {
            false
        }
    }
}

impl App {
    pub(super) fn finish_clipboard_read(&mut self) {
        let Some(read) = self.clipboard_read.as_mut() else {
            return;
        };
        match read.consume() {
            ReadProgress::Pending => {}
            ReadProgress::Complete(bytes) => {
                self.clipboard_read = None;
                if let Ok(text) = String::from_utf8(bytes)
                    && self.apply_key_input(KeyInput::Text(text), true)
                {
                    self.mark_dirty();
                }
            }
            ReadProgress::TooLarge | ReadProgress::Failed => self.clipboard_read = None,
        }
    }
}

impl App {
    pub(super) fn begin_paste(&mut self) {
        if self.clipboard_read.is_some() || self.selection_offer.is_null() {
            return;
        }
        let Some(mime) = self
            .clipboard_offer_mut(self.selection_offer)
            .and_then(|offer| preferred_clipboard_mime(offer))
        else {
            return;
        };
        let Ok((read, write)) = ClipboardRead::new(CLIPBOARD_LIMIT) else {
            return;
        };
        // SAFETY: `selection_offer` is live and Wayland duplicates the supplied write descriptor.
        unsafe { data_offer_receive(self.selection_offer, mime.as_ptr(), write.as_raw_fd()) };
        drop(write);
        self.clipboard_read = Some(read);
    }
}

impl App {
    pub(super) fn enqueue_clipboard_write(&mut self, write: ClipboardWrite) -> bool {
        if self.clipboard_writes.len() >= MAX_CLIPBOARD_WRITES {
            return false;
        }
        self.clipboard_writes.push(write);
        true
    }
}

impl App {
    pub(super) fn take_clipboard_source(
        &mut self,
        proxy: *mut wl_data_source,
    ) -> Option<ClipboardSource> {
        if self
            .clipboard_source
            .as_ref()
            .is_some_and(|source| source.proxy == proxy)
        {
            return self.clipboard_source.take();
        }
        self.retired_clipboard_sources
            .iter()
            .position(|source| source.proxy == proxy)
            .map(|index| self.retired_clipboard_sources.swap_remove(index))
    }
}

impl App {
    pub(super) fn replace_clipboard_source(&mut self, source: ClipboardSource) {
        if let Some(previous) = self.clipboard_source.replace(source) {
            self.retired_clipboard_sources.push(previous);
        }
    }
}

impl App {
    pub(super) fn clipboard_source_text(&self, proxy: *mut wl_data_source) -> Option<&[u8]> {
        self.clipboard_source
            .iter()
            .chain(self.retired_clipboard_sources.iter())
            .find(|source| source.proxy == proxy)
            .map(|source| source.text.as_slice())
    }
}

impl App {
    pub(super) fn clipboard_offer_mut(
        &mut self,
        proxy: *mut wl_data_offer,
    ) -> Option<&mut ClipboardOffer> {
        self.clipboard_offers
            .iter_mut()
            .find(|offer| offer.proxy == proxy)
    }
}

impl App {
    pub(super) unsafe fn destroy_clipboard(&mut self) {
        self.clipboard_read = None;
        self.clipboard_writes.clear();
        if let Some(source) = self.clipboard_source.take() {
            unsafe { proxy_destroy(source.proxy.cast()) };
        }
        for source in self.retired_clipboard_sources.drain(..) {
            unsafe { proxy_destroy(source.proxy.cast()) };
        }
        unsafe { proxy_destroy(self.data_device.cast()) };
        for offer in self.clipboard_offers.drain(..) {
            unsafe { proxy_destroy(offer.proxy.cast()) };
        }
        self.data_device = ptr::null_mut();
        self.selection_offer = ptr::null_mut();
        self.drag_offer = ptr::null_mut();
        self.selection_serial = None;
    }
}
