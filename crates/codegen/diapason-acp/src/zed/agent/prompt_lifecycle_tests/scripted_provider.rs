//! Scripted `LLMProvider` used by the prompt lifecycle transport tests.

use async_trait::async_trait;
use diapason_core::llm::provider::{
    FinishReason, LLMError, LLMProvider, LLMRequest, LLMResponse, LLMStream, LLMStreamEvent,
};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

pub(super) const MODEL: &str = "lifecycle-model";

fn tool_call_response(call_id: &str) -> LLMResponse {
    LLMResponse {
        tool_calls: Some(vec![diapason_core::llm::provider::ToolCall::function(
            call_id.to_string(),
            "list_files".to_string(),
            r#"{"path":""}"#.to_string(),
        )]),
        finish_reason: FinishReason::ToolCalls,
        model: MODEL.to_string(),
        ..LLMResponse::default()
    }
}

/// One scripted provider response.
#[derive(Clone, Copy)]
pub(super) enum ScriptedStep {
    Answer(&'static str),
    /// A completion carrying reasoning but no assistant content.
    ReasoningOnly,
    /// A stream `Completed` event with neither content nor reasoning.
    EmptyCompletion,
    /// No completion event at all: a truncated stream, or an empty buffered
    /// response.
    Empty,
    /// Streams assistant text and then fails, so the client has already seen a
    /// partial draft when the turn fails.
    PartialThenFailure(&'static str),
    /// A completed generation requests a local tool, allowing the streaming
    /// tool-round limit to be exercised over the ACP transport.
    ToolCall(&'static str),
    Failure,
}

/// Shared scripted-provider state, `Arc`-backed so the agent and the test can
/// observe and release each generation.
struct ScriptedShared {
    steps: Mutex<VecDeque<ScriptedStep>>,
    /// Every `LLMRequest` the agent sent, in call order.
    requests: Mutex<Vec<LLMRequest>>,
    call_started: Notify,
    call_release: Notify,
    /// When set, the next `generate` waits for `call_release` before returning.
    hold_next: AtomicBool,
    calls: AtomicUsize,
}

#[derive(Clone)]
/// Scripted provider shared by the lifecycle transport tests.
pub(super) struct ScriptedProvider {
    name: String,
    shared: Arc<ScriptedShared>,
    /// When set, turns call `stream` instead of `generate`.
    streaming: bool,
    supports_tools: bool,
}

impl ScriptedProvider {
    /// Builds a provider that answers with the scripted steps in order.
    pub(super) fn new(name: &str, steps: Vec<ScriptedStep>, hold_first: bool, streaming: bool) -> Self {
        let supports_tools = steps.iter().any(|step| matches!(step, ScriptedStep::ToolCall(_)));
        Self {
            name: name.to_string(),
            shared: Arc::new(ScriptedShared {
                steps: Mutex::new(VecDeque::from(steps)),
                requests: Mutex::new(Vec::new()),
                call_started: Notify::new(),
                call_release: Notify::new(),
                hold_next: AtomicBool::new(hold_first),
                calls: AtomicUsize::new(0),
            }),
            streaming,
            supports_tools,
        }
    }

    /// Pops the next scripted step, defaulting to an empty response.
    fn take_step(&self) -> ScriptedStep {
        // Pop before waiting so a cancelled generation still consumes its
        // scripted step and cannot shift the next turn's response.
        self.shared
            .steps
            .lock()
            .expect("scripted lifecycle steps")
            .pop_front()
            .unwrap_or(ScriptedStep::Empty)
    }

    /// Records the request the agent sent for later assertion.
    fn record_request(&self, request: &LLMRequest) {
        self.shared
            .requests
            .lock()
            .expect("scripted lifecycle requests")
            .push(request.clone());
    }

    /// Every request sent so far, in call order.
    pub(super) fn requests(&self) -> Vec<LLMRequest> {
        self.shared.requests.lock().expect("scripted lifecycle requests").clone()
    }

    /// Counts a provider entry, signals the test, and applies the optional hold.
    async fn begin_call(&self, step: ScriptedStep) -> ScriptedStep {
        let _previous_calls = self.shared.calls.fetch_add(1, Ordering::SeqCst);
        self.shared.call_started.notify_one();
        if self.shared.hold_next.swap(false, Ordering::SeqCst) {
            self.shared.call_release.notified().await;
        }
        step
    }

    /// Signalled when a provider call is entered.
    pub(super) fn call_started(&self) -> &Notify {
        &self.shared.call_started
    }

    /// Releases a provider call held by `hold_first`.
    pub(super) fn release_call(&self) {
        self.shared.call_release.notify_one();
    }

    /// Number of provider calls entered so far.
    pub(super) fn call_count(&self) -> usize {
        self.shared.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl LLMProvider for ScriptedProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn supported_models(&self) -> Vec<String> {
        vec![MODEL.to_string()]
    }

    fn supports_streaming(&self) -> bool {
        self.streaming
    }

    fn supports_tools(&self, _model: &str) -> bool {
        self.supports_tools
    }

    fn validate_request(&self, _request: &LLMRequest) -> Result<(), LLMError> {
        Ok(())
    }

    async fn generate(&self, request: LLMRequest) -> Result<LLMResponse, LLMError> {
        self.record_request(&request);
        let step = self.begin_call(self.take_step()).await;
        match step {
            ScriptedStep::Answer(text) => Ok(LLMResponse {
                content: Some(text.to_string()),
                finish_reason: FinishReason::Stop,
                model: MODEL.to_string(),
                ..LLMResponse::default()
            }),
            ScriptedStep::ReasoningOnly => Ok(LLMResponse {
                content: None,
                reasoning: Some("scripted reasoning".to_string()),
                finish_reason: FinishReason::Stop,
                model: MODEL.to_string(),
                ..LLMResponse::default()
            }),
            ScriptedStep::ToolCall(call_id) => Ok(tool_call_response(call_id)),
            ScriptedStep::Empty | ScriptedStep::EmptyCompletion => Ok(LLMResponse {
                content: None,
                finish_reason: FinishReason::Stop,
                model: MODEL.to_string(),
                ..LLMResponse::default()
            }),
            ScriptedStep::PartialThenFailure(_) | ScriptedStep::Failure => Err(LLMError::InvalidRequest {
                message: "scripted lifecycle provider failure".to_string(),
                metadata: None,
            }),
        }
    }

    async fn stream(&self, request: LLMRequest) -> Result<LLMStream, LLMError> {
        self.record_request(&request);
        if !self.streaming {
            return Err(LLMError::InvalidRequest {
                message: "lifecycle buffered harness does not stream".to_string(),
                metadata: None,
            });
        }
        let step = self.begin_call(self.take_step()).await;
        match step {
            ScriptedStep::Answer(text) => {
                let response = LLMResponse {
                    content: Some(text.to_string()),
                    finish_reason: FinishReason::Stop,
                    model: MODEL.to_string(),
                    ..LLMResponse::default()
                };
                Ok(Box::pin(futures::stream::iter([Ok(LLMStreamEvent::Completed { response: Box::new(response) })])))
            }
            ScriptedStep::ReasoningOnly => {
                let response = LLMResponse {
                    content: None,
                    reasoning: Some("scripted reasoning".to_string()),
                    finish_reason: FinishReason::Stop,
                    model: MODEL.to_string(),
                    ..LLMResponse::default()
                };
                Ok(Box::pin(futures::stream::iter([Ok(LLMStreamEvent::Completed { response: Box::new(response) })])))
            }
            ScriptedStep::ToolCall(call_id) => Ok(Box::pin(futures::stream::iter([Ok(LLMStreamEvent::Completed {
                response: Box::new(tool_call_response(call_id)),
            })]))),
            ScriptedStep::EmptyCompletion => {
                let response = LLMResponse {
                    content: None,
                    finish_reason: FinishReason::Stop,
                    model: MODEL.to_string(),
                    ..LLMResponse::default()
                };
                Ok(Box::pin(futures::stream::iter([Ok(LLMStreamEvent::Completed { response: Box::new(response) })])))
            }
            // An empty stream ends before the completion event, which is the
            // truncated-stream shape the retry policy must classify.
            ScriptedStep::Empty => Ok(Box::pin(futures::stream::iter(Vec::new()))),
            ScriptedStep::PartialThenFailure(text) => Ok(Box::pin(futures::stream::iter([
                Ok(LLMStreamEvent::Token { delta: text.to_string() }),
                Err(LLMError::Network {
                    message: "scripted lifecycle stream failure".to_string(),
                    metadata: None,
                }),
            ]))),
            ScriptedStep::Failure => Err(LLMError::InvalidRequest {
                message: "scripted lifecycle provider failure".to_string(),
                metadata: None,
            }),
        }
    }
}
