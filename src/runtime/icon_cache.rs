use crate::platform::icon::IconPixels;
use crate::platform::icon_worker::IconBitmapKey;
use std::collections::{HashMap, HashSet};

const MAX_ICON_CACHE_ENTRIES: usize = 64;
const MAX_ICON_CACHE_BYTES: usize = MAX_ICON_CACHE_ENTRIES * 512 * 512 * 4;
const MAX_ICON_FAILURES: usize = MAX_ICON_CACHE_ENTRIES;
// One worker can hold 16 queued jobs, one active decode, and 8 completed results.
const MAX_PENDING_ICON_REQUESTS: usize = 25;

#[derive(Clone, Copy)]
struct IconCacheLimits {
    entries: usize,
    bytes: usize,
    failures: usize,
    pending: usize,
}

const ICON_CACHE_LIMITS: IconCacheLimits = IconCacheLimits {
    entries: MAX_ICON_CACHE_ENTRIES,
    bytes: MAX_ICON_CACHE_BYTES,
    failures: MAX_ICON_FAILURES,
    pending: MAX_PENDING_ICON_REQUESTS,
};

struct CachedIcon {
    pixels: IconPixels,
    last_used: u64,
}

/// CPU-side icon state. Visible, prefetched, and pending keys are never evicted.
pub(crate) struct IconCache {
    pixels: HashMap<IconBitmapKey, CachedIcon>,
    pixel_bytes: usize,
    failures: HashMap<IconBitmapKey, u64>,
    pending: HashMap<IconBitmapKey, u64>,
    protected: HashSet<IconBitmapKey>,
    clock: u64,
    limits: IconCacheLimits,
}

impl IconCache {
    pub(crate) fn new() -> Self {
        Self::with_limits(ICON_CACHE_LIMITS)
    }

    fn with_limits(limits: IconCacheLimits) -> Self {
        Self {
            pixels: HashMap::new(),
            pixel_bytes: 0,
            failures: HashMap::new(),
            pending: HashMap::new(),
            protected: HashSet::new(),
            clock: 0,
            limits,
        }
    }

    pub(crate) fn set_protected(
        &mut self,
        visible: &[Option<IconBitmapKey>],
        prefetch: &[IconBitmapKey],
    ) {
        self.protected.clear();
        self.protected.extend(visible.iter().flatten().cloned());
        self.protected.extend(prefetch.iter().cloned());
        self.trim();
    }

    pub(crate) fn touch(&mut self, key: &IconBitmapKey) {
        let used = self.tick();
        if let Some(cached) = self.pixels.get_mut(key) {
            cached.last_used = used;
        }
    }

    pub(crate) fn pixels(&self, key: &IconBitmapKey) -> Option<&IconPixels> {
        self.pixels.get(key).map(|cached| &cached.pixels)
    }

    pub(crate) fn contains_pixels(&self, key: &IconBitmapKey) -> bool {
        self.pixels.contains_key(key)
    }

    pub(crate) fn contains_failure(&self, key: &IconBitmapKey) -> bool {
        self.failures.contains_key(key)
    }

    pub(crate) fn contains_pending(&self, key: &IconBitmapKey) -> bool {
        self.pending.contains_key(key)
    }

    pub(crate) fn begin_request(&mut self, key: IconBitmapKey, generation: u64) -> bool {
        if self.pending.len() >= self.limits.pending {
            return false;
        }
        self.pending.insert(key, generation);
        true
    }

    pub(crate) fn complete_request(&mut self, key: &IconBitmapKey, generation: u64) {
        if self.pending.get(key) == Some(&generation) {
            self.pending.remove(key);
        }
    }

    pub(crate) fn insert_pixels(&mut self, key: IconBitmapKey, pixels: IconPixels) -> bool {
        let bytes = pixels.pixels.len();
        if bytes > self.limits.bytes {
            self.insert_failure(key);
            return false;
        }
        if let Some(previous) = self.pixels.remove(&key) {
            self.pixel_bytes = self
                .pixel_bytes
                .saturating_sub(previous.pixels.pixels.len());
        }
        self.pixel_bytes = self.pixel_bytes.saturating_add(bytes);
        let last_used = self.tick();
        self.pixels.insert(key, CachedIcon { pixels, last_used });
        self.trim_pixels();
        true
    }

    pub(crate) fn insert_failure(&mut self, key: IconBitmapKey) {
        let used = self.tick();
        self.failures.insert(key, used);
        self.trim_failures();
    }

    pub(crate) fn clear(&mut self) {
        self.pixels.clear();
        self.pixel_bytes = 0;
        self.failures.clear();
        self.pending.clear();
        self.protected.clear();
    }

    fn tick(&mut self) -> u64 {
        self.clock = self.clock.saturating_add(1);
        self.clock
    }

    fn trim(&mut self) {
        self.trim_pixels();
        self.trim_failures();
    }

    fn trim_pixels(&mut self) {
        while self.pixels.len() > self.limits.entries || self.pixel_bytes > self.limits.bytes {
            let Some(key) = self
                .pixels
                .iter()
                .filter(|(key, _)| {
                    !self.protected.contains(*key) && !self.pending.contains_key(*key)
                })
                .min_by_key(|(_, cached)| cached.last_used)
                .map(|(key, _)| key.clone())
            else {
                return;
            };
            if let Some(removed) = self.pixels.remove(&key) {
                self.pixel_bytes = self.pixel_bytes.saturating_sub(removed.pixels.pixels.len());
            }
        }
    }

    fn trim_failures(&mut self) {
        while self.failures.len() > self.limits.failures {
            let Some(key) = self
                .failures
                .iter()
                .filter(|(key, _)| {
                    !self.protected.contains(*key) && !self.pending.contains_key(*key)
                })
                .min_by_key(|(_, used)| *used)
                .map(|(key, _)| key.clone())
            else {
                return;
            };
            self.failures.remove(&key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{IconCache, IconCacheLimits};
    use crate::platform::icon::IconPixels;
    use crate::platform::icon_worker::IconBitmapKey;

    fn icon_key(name: &str) -> IconBitmapKey {
        IconBitmapKey {
            desktop_entry: format!("{name}.desktop"),
            icon_name: name.into(),
            generic_icon_name: String::new(),
            fallback_app_name: String::new(),
            theme_dir: String::new(),
            width: 48,
            height: 48,
        }
    }

    fn icon_pixels(bytes: usize) -> IconPixels {
        IconPixels {
            width: 1,
            height: 1,
            pixels: vec![0; bytes],
        }
    }

    fn cache_limits(entries: usize, bytes: usize) -> IconCacheLimits {
        IconCacheLimits {
            entries,
            bytes,
            failures: entries,
            pending: entries,
        }
    }

    #[test]
    fn icon_cache_evicts_least_recent_pixels_for_entry_and_byte_limits() {
        let mut cache = IconCache::with_limits(cache_limits(2, 6));
        let first = icon_key("first");
        let second = icon_key("second");
        let third = icon_key("third");

        assert!(cache.insert_pixels(first.clone(), icon_pixels(3)));
        assert!(cache.insert_pixels(second.clone(), icon_pixels(3)));
        assert!(cache.insert_pixels(third.clone(), icon_pixels(3)));

        assert!(!cache.contains_pixels(&first));
        assert!(cache.contains_pixels(&second));
        assert!(cache.contains_pixels(&third));
        assert_eq!(cache.pixel_bytes, 6);
    }

    #[test]
    fn icon_cache_never_evicts_visible_or_prefetched_keys() {
        let mut cache = IconCache::with_limits(cache_limits(1, 4));
        let visible = icon_key("visible");
        let prefetch = icon_key("prefetch");

        assert!(cache.insert_pixels(visible.clone(), icon_pixels(4)));
        cache.set_protected(&[Some(visible.clone())], std::slice::from_ref(&prefetch));
        assert!(cache.insert_pixels(prefetch.clone(), icon_pixels(4)));

        assert!(cache.contains_pixels(&visible));
        assert!(cache.contains_pixels(&prefetch));
    }

    #[test]
    fn icon_cache_never_evicts_pending_keys_or_exceeds_pending_limit() {
        let mut cache = IconCache::with_limits(cache_limits(1, 4));
        let pending = icon_key("pending");
        let replacement = icon_key("replacement");

        assert!(cache.insert_pixels(pending.clone(), icon_pixels(4)));
        assert!(cache.begin_request(pending.clone(), 1));
        assert!(!cache.begin_request(replacement.clone(), 1));
        assert!(cache.insert_pixels(replacement.clone(), icon_pixels(4)));

        assert!(cache.contains_pixels(&pending));
        assert!(!cache.contains_pixels(&replacement));
    }

    #[test]
    fn icon_failure_cache_evicts_oldest_unprotected_key() {
        let mut cache = IconCache::with_limits(cache_limits(2, 8));
        let first = icon_key("first");
        let second = icon_key("second");
        let third = icon_key("third");

        cache.insert_failure(first.clone());
        cache.insert_failure(second.clone());
        cache.insert_failure(third.clone());

        assert!(!cache.contains_failure(&first));
        assert!(cache.contains_failure(&second));
        assert!(cache.contains_failure(&third));
    }
}
