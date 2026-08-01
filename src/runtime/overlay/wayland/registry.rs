//! Registry state used by overlay lifecycle adapters.

#[derive(Debug, Default)]
pub(crate) struct OverlayRegistryState {
    pub(crate) compositor_name: Option<u32>,
    pub(crate) layer_shell_name: Option<u32>,
    pub(crate) seat_name: Option<u32>,
    pub(crate) outputs: Vec<(u32, i32)>,
}

impl OverlayRegistryState {
    pub(crate) fn remove_output(&mut self, name: u32) -> bool {
        let Some(index) = self.outputs.iter().position(|(output, _)| *output == name) else {
            return false;
        };
        self.outputs.swap_remove(index);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::OverlayRegistryState;

    #[test]
    fn output_removal_drops_only_the_removed_output() {
        let mut state = OverlayRegistryState {
            outputs: vec![(1, 1), (2, 2)],
            ..Default::default()
        };

        assert!(state.remove_output(2));
        assert_eq!(state.outputs, vec![(1, 1)]);
        assert!(!state.remove_output(2));
    }
}
