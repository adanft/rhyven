//! Small process-local deduplication for actionable runtime diagnostics.

use std::collections::HashSet;

#[derive(Default)]
pub(crate) struct OnceDiagnostics {
    emitted: HashSet<String>,
}

impl OnceDiagnostics {
    pub(crate) fn should_emit(&mut self, condition: String) -> bool {
        self.emitted.insert(condition)
    }
}

#[cfg(test)]
mod tests {
    use super::OnceDiagnostics;

    #[test]
    fn emits_each_condition_once() {
        let mut diagnostics = OnceDiagnostics::default();

        assert!(diagnostics.should_emit("icon-a: decoder failure".into()));
        assert!(!diagnostics.should_emit("icon-a: decoder failure".into()));
        assert!(diagnostics.should_emit("icon-a: texture upload failure".into()));
        assert!(diagnostics.should_emit("icon-b: decoder failure".into()));
    }
}
