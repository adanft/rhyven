//! Optional public labels, never authorization or requesting-application identity.
use super::{Identity, Phase, Request, RequestId, Text};

pub(crate) const LABEL_LIMIT: usize = 256;
pub(crate) const POLICY_LIMIT: usize = 512;

pub(crate) fn display_text(value: &str, limit: usize) -> Option<Text> {
    if value.len() > limit || value.chars().any(char::is_control) {
        return None;
    }
    let value = value.trim();
    (!value.is_empty()).then(|| Text::new(value)).flatten()
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub(crate) struct Policy {
    pub(crate) description: Option<Text>,
    pub(crate) vendor: Option<Text>,
}

#[derive(Clone, Debug)]
pub(crate) struct Enrichment {
    pub(crate) request: RequestId,
    pub(crate) action: Text,
    pub(crate) accounts: Vec<(Identity, Text)>,
    pub(crate) policy: Policy,
}

impl Enrichment {
    pub(crate) fn empty(request: &Request) -> Self {
        Self {
            request: request.id,
            action: request.action.clone(),
            accounts: Vec::new(),
            policy: Policy::default(),
        }
    }

    pub(crate) fn applies(&self, request: &Request, phase: &Phase) -> bool {
        self.request == request.id
            && self.action == request.action
            && !matches!(phase, Phase::Cancelling | Phase::Finished(_))
            && self.accounts.len() <= request.identities().len()
            && self.accounts.iter().enumerate().all(|(i, (uid, text))| {
                request.identities().len() > 1
                    && request.identities().contains(uid)
                    && !self.accounts[..i].iter().any(|(old, _)| old == uid)
                    && display_text(text.as_str(), LABEL_LIMIT).as_ref() == Some(text)
            })
            && self
                .policy
                .description
                .as_ref()
                .is_none_or(|t| display_text(t.as_str(), POLICY_LIMIT).as_ref() == Some(t))
            && self
                .policy
                .vendor
                .as_ref()
                .is_none_or(|t| display_text(t.as_str(), LABEL_LIMIT).as_ref() == Some(t))
    }

    pub(crate) fn account_label(&self, uid: Identity) -> String {
        self.accounts
            .iter()
            .find(|(offered, _)| *offered == uid)
            .map_or_else(
                || uid.0.to_string(),
                |(_, name)| format!("{} — {}", uid.0, name.as_str()),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn optional_text_refuses_controls_bidi_oversize_and_empty_values() {
        for value in ["", "  ", "a\nb", "a\tb", "a\0b", "name\u{202e}"] {
            assert!(display_text(value, LABEL_LIMIT).is_none());
        }
        assert!(display_text(&"x".repeat(LABEL_LIMIT + 1), LABEL_LIMIT).is_none());
        assert_eq!(
            display_text("  Zoë  ", LABEL_LIMIT).unwrap().as_str(),
            "Zoë"
        );
    }

    #[test]
    fn labels_only_describe_offered_accounts_of_the_current_live_request() {
        let request = Request::new(
            RequestId(1),
            Text::new("action").unwrap(),
            Text::new("message").unwrap(),
            vec![Identity(1), Identity(2)],
        )
        .unwrap();
        let mut extra = Enrichment::empty(&request);
        extra
            .accounts
            .push((Identity(2), Text::new("Second account").unwrap()));
        assert!(extra.applies(&request, &Phase::Waiting));
        assert_eq!(extra.account_label(Identity(1)), "1");
        assert_eq!(extra.account_label(Identity(2)), "2 — Second account");
        assert!(!extra.applies(&request, &Phase::Cancelling));
        let mut next = request.clone();
        next.id = RequestId(2);
        assert!(!extra.applies(&next, &Phase::Waiting));
        let mut wrong_action = request.clone();
        wrong_action.action = Text::new("other.action").unwrap();
        assert!(!extra.applies(&wrong_action, &Phase::Waiting));
        extra
            .accounts
            .push((Identity(2), Text::new("Duplicate").unwrap()));
        assert!(!extra.applies(&request, &Phase::Waiting));
        extra.accounts.pop();
        extra
            .accounts
            .push((Identity(999), Text::new("Not offered").unwrap()));
        assert!(!extra.applies(&request, &Phase::Waiting));
    }
}
