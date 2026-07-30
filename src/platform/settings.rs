//! Minimal schema-safe GSettings access shared by platform adapters.

use std::ffi::{CStr, c_char, c_int, c_void};

#[link(name = "gobject-2.0")]
unsafe extern "C" {
    fn g_object_unref(object: *mut c_void);
}

#[link(name = "gio-2.0")]
unsafe extern "C" {
    fn g_settings_schema_source_get_default() -> *mut c_void;
    fn g_settings_schema_source_lookup(
        source: *mut c_void,
        schema_id: *const c_char,
        recursive: c_int,
    ) -> *mut c_void;
    fn g_settings_schema_has_key(schema: *mut c_void, name: *const c_char) -> c_int;
    fn g_settings_schema_unref(schema: *mut c_void);
    fn g_settings_new(schema_id: *const c_char) -> *mut c_void;
    fn g_settings_get_string(settings: *mut c_void, key: *const c_char) -> *mut c_char;
}

#[link(name = "glib-2.0")]
unsafe extern "C" {
    fn g_free(memory: *mut c_void);
}

pub(super) fn string(schema_id: &CStr, key: &CStr) -> Option<String> {
    // SAFETY: GLib returns a borrowed schema source and owned schema, settings, and string
    // objects. This function releases every owned object before returning.
    unsafe {
        let source = g_settings_schema_source_get_default();
        if source.is_null() {
            return None;
        }
        let schema = g_settings_schema_source_lookup(source, schema_id.as_ptr(), 1);
        if schema.is_null() {
            return None;
        }
        let has_key = g_settings_schema_has_key(schema, key.as_ptr()) != 0;
        g_settings_schema_unref(schema);
        if !has_key {
            return None;
        }
        let settings = g_settings_new(schema_id.as_ptr());
        if settings.is_null() {
            return None;
        }
        let raw = g_settings_get_string(settings, key.as_ptr());
        g_object_unref(settings);
        if raw.is_null() {
            return None;
        }
        let value = CStr::from_ptr(raw).to_str().ok().map(str::to_owned);
        g_free(raw.cast());
        value
    }
}
