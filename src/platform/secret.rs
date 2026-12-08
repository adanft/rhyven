//! Bounded response memory. This protects our allocation, not input-library or kernel copies.

use std::ffi::{CStr, c_int, c_long, c_void};
use std::ptr;
use std::sync::OnceLock;
use std::sync::atomic::{Ordering, compiler_fence};

pub(crate) const PASSWORD_LIMIT: usize = 1024;
const FALLBACK_PAGE_SIZE: usize = 4096;
/// `_SC_PAGESIZE` on Linux glibc (`<bits/confname.h>`).
const SC_PAGESIZE: c_int = 30;
const PROT_READ: c_int = 1;
const PROT_WRITE: c_int = 2;
const MAP_PRIVATE: c_int = 2;
const MAP_ANONYMOUS: c_int = 0x20;
const MADV_DONTDUMP: c_int = 16;
const MADV_WIPEONFORK: c_int = 18;

unsafe extern "C" {
    fn sysconf(name: c_int) -> c_long;
    fn mmap(
        address: *mut c_void,
        length: usize,
        protection: c_int,
        flags: c_int,
        fd: c_int,
        offset: isize,
    ) -> *mut c_void;
    fn munmap(address: *mut c_void, length: usize) -> c_int;
    fn mlock(address: *const c_void, length: usize) -> c_int;
    fn madvise(address: *mut c_void, length: usize, advice: c_int) -> c_int;
}

/// Runtime page size for one locked secret mapping, always at least `PASSWORD_LIMIT + 1`.
fn secret_page_size() -> usize {
    static PAGE_SIZE: OnceLock<usize> = OnceLock::new();
    *PAGE_SIZE.get_or_init(|| {
        // SAFETY: `sysconf(_SC_PAGESIZE)` takes a constant selector and queries kernel page size.
        let reported = unsafe { sysconf(SC_PAGESIZE) };
        let page = usize::try_from(reported)
            .ok()
            .filter(|&size| size >= FALLBACK_PAGE_SIZE && size.is_power_of_two())
            .unwrap_or(FALLBACK_PAGE_SIZE);
        page.max(PASSWORD_LIMIT + 1)
    })
}

/// An exclusively owned mapping; never cloned, formatted, or shared between threads.
pub(crate) struct Secret {
    page: *mut u8,
    page_size: usize,
    len: usize,
    locked: bool,
    advised: bool,
}

// SAFETY: the mapping has exactly one owner and all borrows are tied to that owner.
// Moving it transfers ownership without copying bytes. It is deliberately not Sync.
unsafe impl Send for Secret {}

impl Secret {
    /// Preserves the lock screen's historical best-effort protection behavior.
    pub(crate) fn new() -> Option<Self> {
        let page_size = secret_page_size();
        // SAFETY: anonymous mmap takes no input pointer and returns a fresh owned mapping.
        let page = unsafe {
            mmap(
                ptr::null_mut(),
                page_size,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if page == (-1_isize) as *mut c_void || page.is_null() {
            return None;
        }
        // SAFETY: all operations are confined to the fresh mapping.
        let (locked, advised) = unsafe {
            let locked = mlock(page, page_size) == 0;
            let no_dump = madvise(page, page_size, MADV_DONTDUMP) == 0;
            let no_inherit = madvise(page, page_size, MADV_WIPEONFORK) == 0;
            (locked, no_dump && no_inherit)
        };
        Some(Self {
            page: page.cast(),
            page_size,
            len: 0,
            locked,
            advised,
        })
    }

    /// Authentication fails closed if locking or either protective advice was refused.
    pub(crate) fn protected() -> Option<Self> {
        Self::new().and_then(Self::require_protection)
    }

    fn require_protection(self) -> Option<Self> {
        (self.locked && self.advised).then_some(self)
    }

    pub(crate) fn is_locked(&self) -> bool {
        self.locked
    }

    pub(crate) fn push_char(&mut self, character: char) -> bool {
        let mut encoded = [0_u8; 4];
        let bytes = character.encode_utf8(&mut encoded).as_bytes();
        let fits = self.len + bytes.len() <= PASSWORD_LIMIT;
        if fits {
            for (offset, byte) in bytes.iter().enumerate() {
                // SAFETY: the bound above leaves space for a terminator in the mapping.
                unsafe { self.page.add(self.len + offset).write_volatile(*byte) };
            }
            self.len += bytes.len();
        }
        // Wipe on refusal too. The char argument/register and upstream input copies are outside
        // this allocation's guarantee; callers must not build a String to supply characters.
        wipe(encoded.as_mut_ptr(), encoded.len());
        fits
    }

    pub(crate) fn pop_char(&mut self) {
        if self.len == 0 {
            return;
        }
        let bytes = self.as_bytes();
        let mut start = bytes.len() - 1;
        while start > 0 && (bytes[start] & 0xc0) == 0x80 {
            start -= 1;
        }
        // SAFETY: start..len is within the owned mapping.
        wipe(unsafe { self.page.add(start) }, self.len - start);
        self.len = start;
    }

    pub(crate) fn clear(&mut self) {
        wipe(self.page, self.len);
        self.len = 0;
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }
    #[allow(dead_code, reason = "companion to len, also exercised by tests")]
    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Borrow only at an authentication transport boundary; never copy into UI history.
    pub(crate) fn as_bytes(&self) -> &[u8] {
        // SAFETY: len initialized bytes, bounded by the mapping's lifetime.
        unsafe { std::slice::from_raw_parts(self.page, self.len) }
    }

    #[cfg(test)]
    pub(super) fn allocation_is_zeroed(&self) -> bool {
        // SAFETY: inspect the owned live mapping directly, not memory beyond an empty borrowed
        // response slice and never memory after munmap.
        unsafe { std::slice::from_raw_parts(self.page, self.page_size) }
            .iter()
            .all(|byte| *byte == 0)
    }

    /// A checked, allocation-free native response borrow. Embedded NUL is refused, not cut.
    #[allow(dead_code, reason = "native authentication response boundary")]
    pub(crate) fn as_cstr(&self) -> Option<&CStr> {
        // SAFETY: the mapping starts zeroed; editing wipes removed bytes and never writes past
        // PASSWORD_LIMIT, so the byte immediately after len is always a readable zero.
        CStr::from_bytes_with_nul(unsafe { std::slice::from_raw_parts(self.page, self.len + 1) })
            .ok()
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(self.page, self.page_size);
        // SAFETY: exclusively owned mapping, wiped while live; munmap also releases its lock.
        let _ = unsafe { munmap(self.page.cast(), self.page_size) };
    }
}

/// Every caller supplies a live, writable region it owns. Kept inside the platform boundary.
pub(super) fn wipe(start: *mut u8, len: usize) {
    for offset in 0..len {
        // SAFETY: callers supply their owned region and its valid length.
        unsafe { start.add(offset).write_volatile(0) };
    }
    compiler_fence(Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_borrow_is_terminated_at_capacity_and_rejects_embedded_nul() {
        let mut value = Secret::new().unwrap();
        for _ in 0..PASSWORD_LIMIT {
            assert!(value.push_char('x'));
        }
        assert_eq!(value.as_cstr().unwrap().to_bytes().len(), PASSWORD_LIMIT);
        assert!(!value.push_char('é'));
        value.clear();
        assert!(value.push_char('\0'));
        assert!(value.as_cstr().is_none());
    }

    #[test]
    fn removed_utf8_and_cleared_bytes_are_zero_while_mapping_is_live() {
        let mut value = Secret::new().unwrap();
        for ch in "aé🔒".chars() {
            value.push_char(ch);
        }
        value.pop_char();
        assert_eq!(value.as_bytes(), "aé".as_bytes());
        // SAFETY: the allocation remains live and is at least `value.page_size` bytes long.
        assert!(
            unsafe { std::slice::from_raw_parts(value.page.add(3), 4) }
                .iter()
                .all(|b| *b == 0)
        );
        value.clear();
        // SAFETY: inspect before free, never a dangling allocation.
        assert!(
            unsafe { std::slice::from_raw_parts(value.page, value.page_size) }
                .iter()
                .all(|b| *b == 0)
        );
    }

    #[test]
    fn runtime_page_size_is_a_valid_power_of_two_covering_password_limit() {
        let size = secret_page_size();
        assert!(size >= FALLBACK_PAGE_SIZE);
        assert!(size > PASSWORD_LIMIT);
        assert!(size.is_power_of_two());
    }

    #[test]
    fn checked_protection_rejects_an_unlocked_owner() {
        let value = Secret::new().unwrap();
        let mut refused = value;
        refused.locked = false;
        assert!(refused.require_protection().is_none());
    }
}
