//! Shared observations of streamed ACP tool-input previews.
use super::super::acp;
use super::support::tool_content_text;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

pub(super) struct PreviewObservation {
    pub id: String,
    pub status: Option<acp::ToolCallStatus>,
    pub content: String,
}

pub(super) type PreviewStatuses = Arc<Mutex<Vec<PreviewObservation>>>;

pub(super) fn record_preview(
    observations: &PreviewStatuses,
    update: acp::SessionUpdate,
    marker: &str,
    visible: &Notify,
) {
    let observation = match update {
        acp::SessionUpdate::ToolCall(call) => PreviewObservation {
            id: call.tool_call_id.0.as_ref().to_string(),
            status: Some(call.status),
            content: tool_content_text(&call.content),
        },
        acp::SessionUpdate::ToolCallUpdate(update) => PreviewObservation {
            id: update.tool_call_id.0.as_ref().to_string(),
            status: update.fields.status,
            content: update.fields.content.as_deref().map(tool_content_text).unwrap_or_default(),
        },
        _ => return,
    };
    let matched = observation.content.contains(marker);
    observations.lock().expect("preview statuses").push(observation);
    if matched {
        visible.notify_one();
    }
}
