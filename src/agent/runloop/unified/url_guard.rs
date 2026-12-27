//! Interactive approval for browser links.
pub(crate) use crate::browser::{UrlGuardPrompt, open_external_url};
use diapason_ui::tui::app::{InlineListItem, InlineListSelection, ListOverlayRequest, TransientRequest};
pub(crate) const URL_GUARD_TITLE: &str = "Open External Link";
pub(crate) const URL_GUARD_APPROVE_ACTION: &str = "url_guard:approve";
pub(crate) const URL_GUARD_DENY_ACTION: &str = "url_guard:deny";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UrlGuardDecision {
    Approve,
    Deny,
}

impl UrlGuardPrompt {
    pub(crate) fn lines(&self) -> Vec<String> {
        let mut lines = self.cli_lines();
        lines.push(format!("URL: {}", self.url()));
        lines.push("Choose Open to continue or Cancel to stay in Diapason.".to_string());
        lines
    }

    pub(crate) fn items(&self) -> Vec<InlineListItem> {
        let badge = if self.insecure_transport() {
            Some("HTTP".to_string())
        } else if self.local_or_private() {
            Some("Local".to_string())
        } else if self.trusted_host() {
            Some("Known".to_string())
        } else {
            Some("HTTPS".to_string())
        };

        vec![
            InlineListItem {
                title: "Cancel".to_string(),
                subtitle: Some("Do not open this link.".to_string()),
                badge: Some("Default".to_string()),
                indent: 0,
                selection: Some(InlineListSelection::ConfigAction(URL_GUARD_DENY_ACTION.to_string())),
                search_value: None,
            },
            InlineListItem {
                title: "Open in browser".to_string(),
                subtitle: Some("Launch the exact URL in your default browser after approval.".to_string()),
                badge,
                indent: 0,
                selection: Some(InlineListSelection::ConfigAction(URL_GUARD_APPROVE_ACTION.to_string())),
                search_value: None,
            },
        ]
    }

    pub(crate) fn default_selection(&self) -> InlineListSelection {
        InlineListSelection::ConfigAction(URL_GUARD_DENY_ACTION.to_string())
    }

    pub(crate) fn request(&self) -> TransientRequest {
        TransientRequest::List(ListOverlayRequest {
            title: URL_GUARD_TITLE.to_string(),
            lines: self.lines(),
            footer_hint: None,
            items: self.items(),
            selected: Some(self.default_selection()),
            search: None,
            hotkeys: Vec::new(),
        })
    }
}

pub(crate) fn url_guard_decision(selection: &InlineListSelection) -> Option<UrlGuardDecision> {
    match selection {
        InlineListSelection::ConfigAction(action) if action == URL_GUARD_APPROVE_ACTION => {
            Some(UrlGuardDecision::Approve)
        }
        InlineListSelection::ConfigAction(action) if action == URL_GUARD_DENY_ACTION => Some(UrlGuardDecision::Deny),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        URL_GUARD_APPROVE_ACTION, URL_GUARD_DENY_ACTION, URL_GUARD_TITLE, UrlGuardDecision, UrlGuardPrompt,
        url_guard_decision,
    };
    use diapason_ui::tui::app::{InlineListSelection, TransientRequest};

    #[test]
    fn request_defaults_to_deny_selection() {
        let prompt = UrlGuardPrompt::parse("https://example.com/docs".to_string()).expect("https prompt");

        match prompt.request() {
            TransientRequest::List(request) => {
                assert_eq!(request.title, URL_GUARD_TITLE);
                assert_eq!(request.selected, Some(prompt.default_selection()));
            }
            other => panic!("expected list request, got {other:?}"),
        }
    }

    #[test]
    fn decision_mapping_accepts_approve_and_deny_actions() {
        assert_eq!(
            url_guard_decision(&InlineListSelection::ConfigAction(URL_GUARD_APPROVE_ACTION.to_string(),)),
            Some(UrlGuardDecision::Approve)
        );
        assert_eq!(
            url_guard_decision(&InlineListSelection::ConfigAction(URL_GUARD_DENY_ACTION.to_string(),)),
            Some(UrlGuardDecision::Deny)
        );
    }
}
