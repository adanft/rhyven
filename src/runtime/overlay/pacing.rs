/// Render eligibility state shared by layer-shell sessions.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RenderPacing {
    dirty: bool,
    frame_ready: bool,
}

impl Default for RenderPacing {
    fn default() -> Self {
        Self {
            dirty: false,
            frame_ready: true,
        }
    }
}

impl RenderPacing {
    pub(crate) fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub(crate) fn can_render(self, width: i32, height: i32) -> bool {
        self.dirty && self.frame_ready && width > 0 && height > 0
    }

    pub(crate) fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub(crate) fn mark_frame_submitted(&mut self) {
        self.frame_ready = false;
    }

    pub(crate) fn accept_frame_completion(&mut self) {
        self.frame_ready = true;
    }

    /// Discards render authorization carried by a frame callback that is being cancelled.
    pub(crate) fn reset(&mut self) {
        self.dirty = false;
        self.frame_ready = true;
    }

    pub(crate) fn mark_render_succeeded(&mut self) {
        self.dirty = false;
    }
}

#[cfg(test)]
mod tests {
    use super::RenderPacing;

    #[test]
    fn clean_surface_does_not_render() {
        assert!(!RenderPacing::default().can_render(640, 480));
    }

    #[test]
    fn pending_frame_blocks_a_dirty_surface_until_completion() {
        let mut pacing = RenderPacing::default();
        pacing.mark_dirty();
        pacing.mark_frame_submitted();

        assert!(!pacing.can_render(640, 480));

        pacing.accept_frame_completion();
        assert!(pacing.can_render(640, 480));
    }

    #[test]
    fn dirty_ready_surface_can_render_and_success_cleans_it() {
        let mut pacing = RenderPacing::default();
        pacing.mark_dirty();

        assert!(pacing.can_render(640, 480));

        pacing.mark_render_succeeded();
        assert!(!pacing.can_render(640, 480));
    }

    #[test]
    fn zero_dimensions_defer_a_dirty_render_until_a_positive_size_arrives() {
        let mut pacing = RenderPacing::default();
        pacing.mark_dirty();

        assert!(!pacing.can_render(0, 480));
        assert!(!pacing.can_render(640, 0));
        assert!(pacing.can_render(640, 480));
    }

    #[test]
    fn reset_discards_dirty_work_and_a_pending_frame() {
        let mut pacing = RenderPacing::default();
        pacing.mark_dirty();
        pacing.mark_frame_submitted();

        pacing.reset();

        assert!(!pacing.can_render(640, 480));
    }
}
