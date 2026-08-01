//! Icon cache keys and bounded visible-window prefetch policy.

use super::*;
use crate::features::launcher::ui::AppGrid;
use crate::platform::apps::AppEntry;
use crate::platform::icon::IconPixels;
use crate::platform::icon_worker::IconBitmapKey;
use std::collections::{HashMap, HashSet};

const ICON_PREFETCH_ROWS: usize = 1;

pub(super) fn prioritized_icon_indices(grid: AppGrid, count: usize) -> Vec<usize> {
    let visible = grid.visible_range(count);
    let prefetch_end = visible
        .end
        .saturating_add(grid.columns.saturating_mul(ICON_PREFETCH_ROWS))
        .min(count);
    let mut indices = Vec::with_capacity(prefetch_end.saturating_sub(visible.start));
    indices.extend(visible.start..prefetch_end);
    indices
}

pub(super) fn icon_bitmap_key(app: &AppEntry, icon_name: &str, dimension: u32) -> IconBitmapKey {
    IconBitmapKey {
        desktop_entry: app.id.clone(),
        icon_name: icon_name.into(),
        width: dimension,
        height: dimension,
    }
}

pub(super) fn should_submit_icon_request(
    key: &IconBitmapKey,
    pixels: &HashMap<IconBitmapKey, IconPixels>,
    failures: &HashSet<IconBitmapKey>,
    pending: &HashMap<IconBitmapKey, u64>,
) -> bool {
    !pixels.contains_key(key) && !failures.contains(key) && !pending.contains_key(key)
}

impl App {
    pub(super) fn shutdown_icon_worker(&mut self) {
        if let Some(mut worker) = self.icon_worker.take() {
            worker.shutdown();
        }
    }
}

impl App {
    pub(super) fn apply_icon_result(&mut self, result: DecodedIcon) -> bool {
        if self.pending_icon_requests.get(&result.request.key) == Some(&result.request.generation) {
            self.pending_icon_requests.remove(&result.request.key);
        }
        if !result_is_current(&result.request, self.icon_cache_generation) {
            return false;
        }
        match result.pixels {
            Ok(pixels) => {
                self.icon_pixels.insert(result.request.key, pixels);
                true
            }
            Err(_) => {
                self.icon_failures.insert(result.request.key);
                true
            }
        }
    }
}

impl App {
    pub(super) fn drain_icon_results(&mut self) {
        let Some(worker) = &self.icon_worker else {
            return;
        };
        let results = worker.drain();
        let mut changed = false;
        for result in results {
            changed |= self.apply_icon_result(result);
        }
        if changed {
            self.mark_dirty();
        }
    }
}

impl App {
    pub(super) fn submit_icon_jobs(&mut self, sources: &[IconBitmapKey]) {
        let Some(worker) = &self.icon_worker else {
            return;
        };
        for key in sources {
            if should_submit_icon_request(
                key,
                &self.icon_pixels,
                &self.icon_failures,
                &self.pending_icon_requests,
            ) {
                self.pending_icon_requests
                    .insert(key.clone(), self.icon_cache_generation);
                let request = IconRequest {
                    key: key.clone(),
                    generation: self.icon_cache_generation,
                };
                if !matches!(worker.submit(request), Admission::Accepted) {
                    self.pending_icon_requests.remove(key);
                }
            }
        }
    }
}

impl App {
    pub(super) fn invalidate_icon_cache(&mut self) {
        self.icon_cache_generation = self.icon_cache_generation.saturating_add(1);
        self.icon_pixels.clear();
        self.icon_failures.clear();
        self.pending_icon_requests.clear();
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.invalidate_icon_cache();
        }
    }
}

impl App {
    pub(super) fn update_visible_icon_sources(&mut self, sources: HashSet<IconBitmapKey>) {
        self.visible_icon_sources = sources;
    }
}
