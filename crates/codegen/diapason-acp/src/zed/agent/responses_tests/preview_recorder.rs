//! Shared observations of streamed ACP tool-input previews.
use super::super::acp;
use super::support::tool_content_text;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

pub(super) struct PreviewObservation {
    pub call_id: String,
    pub status: Option<acp::ToolCallStatus>,
    pub content: String,
}

pub(super) type PreviewStatuses = Arc<Mutex<Vec<PreviewObservation>>>;

pub(super) fn record_notification(
    observations: &PreviewStatuses,
    update: acp::SessionUpdate,
    marker: &str,
    visible: &Notify,
    model_output: &AtomicUsize,
) {
    match update {
        acp::SessionUpdate::AgentMessageChunk(_) | acp::SessionUpdate::AgentThoughtChunk(_) => {
            let _previous_output_count = model_output.fetch_add(1, Ordering::SeqCst);
        }
        update => record_preview(observations, update, marker, visible),
    }
}

fn record_preview(observations: &PreviewStatuses, update: acp::SessionUpdate, marker: &str, visible: &Notify) {
    let observation = match update {
        acp::SessionUpdate::ToolCall(call) => PreviewObservation {
            call_id: call.tool_call_id.0.as_ref().to_string(),
            status: Some(call.status),
            content: tool_content_text(&call.content),
        },
        acp::SessionUpdate::ToolCallUpdate(update) => PreviewObservation {
            call_id: update.tool_call_id.0.as_ref().to_string(),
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
