//! Process-level allocator policy for long-lived resident buffers.
//!
//! Glibc's `ptmalloc2` raises its dynamic `M_MMAP_THRESHOLD` up to 32 MiB after the
//! first large `free()`, causing subsequent decoded wallpaper buffers allocated on
//! `rhyven-wallpaper` to land inside that worker's thread arena where they stay
//! dirty even after the main thread drops them (and are not reclaimed by
//! `malloc_trim(0)`). Pinning `M_MMAP_THRESHOLD` at 1 MiB at resident startup keeps
//! ordinary UI, Mesa, and Pango allocations inside fast arenas while ensuring
//! multi-megabyte wallpaper and image decode buffers always return to the kernel
//! immediately via `munmap(2)` on drop.

#[cfg(target_env = "gnu")]
const M_MMAP_THRESHOLD: std::ffi::c_int = -3;

/// Allocations at or above 1 MiB bypass glibc arenas and return directly to the OS on drop.
pub(crate) const LARGE_BUFFER_MMAP_THRESHOLD: usize = 1024 * 1024;

#[cfg(target_env = "gnu")]
unsafe extern "C" {
    fn mallopt(param: std::ffi::c_int, value: std::ffi::c_int) -> std::ffi::c_int;
}

/// Configures glibc so multi-megabyte wallpaper buffers always release back to the kernel.
///
/// Must be called once during single-threaded resident startup before worker threads spawn.
pub(crate) fn configure_large_buffer_reclaim() {
    #[cfg(target_env = "gnu")]
    {
        let Ok(threshold) = std::ffi::c_int::try_from(LARGE_BUFFER_MMAP_THRESHOLD) else {
            return;
        };
        // SAFETY: `mallopt` is invoked once during single-threaded resident startup with glibc's
        // documented `M_MMAP_THRESHOLD` (-3) option and a validated positive `c_int` byte bound.
        unsafe {
            let _ = mallopt(M_MMAP_THRESHOLD, threshold);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::LARGE_BUFFER_MMAP_THRESHOLD;

    #[test]
    fn large_buffer_threshold_fits_c_int_and_sits_below_hd_wallpaper() {
        // Even a 1280x720 RGBA wallpaper (3.68 MiB) must exceed the threshold so it always
        // maps directly and unmaps on drop, while sub-MiB UI/Mesa allocations stay in arenas.
        const {
            let hd_rgba = 1280 * 720 * 4;
            assert!(LARGE_BUFFER_MMAP_THRESHOLD >= 256 * 1024);
            assert!(LARGE_BUFFER_MMAP_THRESHOLD < hd_rgba);
            assert!(LARGE_BUFFER_MMAP_THRESHOLD <= std::ffi::c_int::MAX as usize);
        }
        assert!(std::ffi::c_int::try_from(LARGE_BUFFER_MMAP_THRESHOLD).is_ok());
    }
}
