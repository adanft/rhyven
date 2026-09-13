//! Resident-only cooperative termination through GLib's UNIX signal sources.
//! No signal masks are changed: exec children regain default caught-signal dispositions.

use super::glib_context::GlibContext;
use std::cell::Cell;
use std::ffi::{c_int, c_uint, c_void};

unsafe extern "C" {
    fn g_unix_signal_source_new(signal: c_int) -> *mut c_void;
    fn g_source_set_callback(
        source: *mut c_void,
        callback: Option<unsafe extern "C" fn(*mut c_void) -> c_int>,
        data: *mut c_void,
        notify: Option<unsafe extern "C" fn(*mut c_void)>,
    );
    fn g_source_attach(source: *mut c_void, context: *mut c_void) -> c_uint;
    fn g_source_destroy(source: *mut c_void);
    fn g_source_unref(source: *mut c_void);
}

pub(crate) struct Shutdown {
    sources: Vec<*mut c_void>,
    requested: Box<Cell<bool>>,
    context: GlibContext,
}

impl Shutdown {
    /// Install only in the resident entry point, before its services or workers start.
    /// GLib owns the async-signal-safe handler; our callback runs on the polling thread.
    pub(crate) fn new() -> Result<Self, String> {
        let mut owner = Self {
            sources: Vec::with_capacity(2),
            requested: Box::new(Cell::new(false)),
            context: GlibContext::new().ok_or("unable to create shutdown context")?,
        };
        for signal in [2, 15] {
            // Linux SIGINT and SIGTERM.
            // SAFETY: supported GLib UNIX signals; the source's owned reference is released below.
            let source = unsafe { g_unix_signal_source_new(signal) };
            if source.is_null() {
                return Err("unable to create shutdown signal source".into());
            }
            owner.sources.push(source);
            // SAFETY: the boxed cell has a stable address and outlives both sources. Only this
            // private context dispatches the callback, on its owner thread, never in the handler.
            unsafe {
                g_source_set_callback(
                    source,
                    Some(requested),
                    owner.requested.as_ref().as_ptr().cast(),
                    None,
                );
                if g_source_attach(source, owner.context.as_ptr()) == 0 {
                    return Err("unable to attach shutdown signal source".into());
                }
            }
        }
        Ok(owner)
    }

    pub(crate) fn context(&self) -> &GlibContext {
        &self.context
    }

    pub(crate) fn requested(&self) -> bool {
        self.requested.get()
    }
}

unsafe extern "C" fn requested(data: *mut c_void) -> c_int {
    // SAFETY: points into the live boxed Cell<bool>; dispatch and inspection share one thread.
    unsafe { data.cast::<bool>().write(true) };
    1 // Remain installed throughout teardown; repeated requests are idempotent.
}

impl Drop for Shutdown {
    fn drop(&mut self) {
        for source in self.sources.drain(..) {
            // SAFETY: each reference is owned here; destroy detaches before callback data drops.
            unsafe {
                g_source_destroy(source);
                g_source_unref(source);
            }
        }
    }
}
