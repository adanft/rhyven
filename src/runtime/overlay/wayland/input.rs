//! Dynamic seat capability state shared by overlays.

#[derive(Debug, Default)]
pub(crate) struct OverlayInputState {
    pub(crate) has_pointer: bool,
    pub(crate) has_keyboard: bool,
}

impl OverlayInputState {
    pub(crate) fn update_capabilities(&mut self, capabilities: u32) -> bool {
        let next_pointer = capabilities & 1 != 0;
        let next_keyboard = capabilities & 2 != 0;
        let changed = self.has_pointer != next_pointer || self.has_keyboard != next_keyboard;
        self.has_pointer = next_pointer;
        self.has_keyboard = next_keyboard;
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::OverlayInputState;

    #[test]
    fn seat_capabilities_are_dynamic() {
        let mut state = OverlayInputState::default();
        assert!(state.update_capabilities(3));
        assert!(state.has_pointer && state.has_keyboard);
        assert!(state.update_capabilities(0));
        assert!(!state.has_pointer && !state.has_keyboard);
    }
}
