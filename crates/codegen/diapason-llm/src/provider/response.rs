//! Provider-neutral response, stream-event, and stream alias types shared by LLM providers.

use std::pin::Pin;

pub use diapason_commons::llm::{FinishReason, LLMError, LLMResponse, Usage};

#[derive(Debug, Clone)]
pub enum LLMStreamEvent {
    Token { delta: String },
    Reasoning { delta: String },
    ReasoningSignature { signature: String },
    ReasoningStage { stage: String },
    Completed { response: Box<LLMResponse> },
}

#[derive(Debug, Clone)]
pub enum NormalizedStreamEvent {
    TextDelta {
        delta: String,
    },
    ReasoningDelta {
        delta: String,
    },
    /// A provider-native reasoning stage transition.
    ReasoningStage {
        stage: String,
    },
    ToolCallStart {
        call_id: String,
        name: Option<String>,
    },
    ToolCallDelta {
        call_id: String,
        delta: String,
    },
    Usage {
        usage: Usage,
    },
    Done {
        response: Box<LLMResponse>,
    },
}

impl NormalizedStreamEvent {
    /// Whether this decoded event supplies output for first-chunk timing.
    pub fn has_output(&self) -> bool {
        match self {
            Self::TextDelta { delta } | Self::ReasoningDelta { delta } | Self::ToolCallDelta { delta, .. } => {
                !delta.is_empty()
            }
            Self::ToolCallStart { call_id, name } => {
                !call_id.is_empty() || name.as_ref().is_some_and(|name| !name.is_empty())
            }
            Self::Done { response } => {
                response.content.as_ref().is_some_and(|text| !text.is_empty())
                    || response.reasoning.as_ref().is_some_and(|text| !text.is_empty())
                    || response.tool_calls.as_ref().is_some_and(|calls| !calls.is_empty())
            }
            Self::Usage { .. } | Self::ReasoningStage { .. } => false,
        }
    }
}

pub type LLMStream = Pin<Box<dyn futures::Stream<Item = Result<LLMStreamEvent, LLMError>> + Send>>;

pub type BorrowedLLMStream<'a> = Pin<Box<dyn futures::Stream<Item = Result<LLMStreamEvent, LLMError>> + Send + 'a>>;

pub type LLMNormalizedStream = Pin<Box<dyn futures::Stream<Item = Result<NormalizedStreamEvent, LLMError>> + Send>>;

impl LLMStreamEvent {
    pub(crate) fn into_normalized(self) -> Vec<NormalizedStreamEvent> {
        match self {
            Self::Token { delta } => vec![NormalizedStreamEvent::TextDelta { delta }],
            Self::Reasoning { delta } => vec![NormalizedStreamEvent::ReasoningDelta { delta }],
            Self::ReasoningSignature { .. } => Vec::new(),
            Self::ReasoningStage { stage } => vec![NormalizedStreamEvent::ReasoningStage { stage }],
            Self::Completed { response } => {
                let mut events = Vec::new();
                if let Some(usage) = response.usage.clone() {
                    events.push(NormalizedStreamEvent::Usage { usage });
                }
                events.push(NormalizedStreamEvent::Done { response });
                events
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FinishReason, LLMResponse, LLMStreamEvent, NormalizedStreamEvent, Usage};

    #[test]
    fn completed_event_emits_usage_before_done() {
        let events = LLMStreamEvent::Completed {
            response: Box::new(LLMResponse {
                content: Some("done".to_string()),
                model: "gpt-5.6-sol".to_string(),
                tool_calls: None,
                usage: Some(Usage {
                    prompt_tokens: 10,
                    completion_tokens: 5,
                    reasoning_output_tokens: None,
                    total_tokens: 15,
                    cached_prompt_tokens: None,
                    cache_creation_tokens: None,
                    cache_read_tokens: None,
                    iterations: None,
                }),
                finish_reason: FinishReason::Stop,
                reasoning: None,
                reasoning_details: None,
                organization_id: None,
                request_id: None,
                tool_references: Vec::new(),
                compaction: None,
            }),
        }
        .into_normalized();

        assert!(matches!(events.first(), Some(NormalizedStreamEvent::Usage { .. })));
        assert!(matches!(events.last(), Some(NormalizedStreamEvent::Done { .. })));
    }

    #[test]
    fn token_event_maps_to_text_delta() {
        let events = LLMStreamEvent::Token { delta: "hello".to_string() }.into_normalized();

        assert!(matches!(
            events.as_slice(),
            [NormalizedStreamEvent::TextDelta { delta }] if delta == "hello"
        ));
    }

    #[test]
    fn reasoning_stage_is_preserved_by_normalization() {
        let events = LLMStreamEvent::ReasoningStage { stage: "analysis".to_string() }.into_normalized();

        assert!(matches!(
            events.as_slice(),
            [NormalizedStreamEvent::ReasoningStage { stage }] if stage == "analysis"
        ));
    }
}

#[cfg(test)]
mod output_tests {
    use super::NormalizedStreamEvent::*;
    use rstest::rstest;

    #[rstest]
    #[case(TextDelta {delta:String::new()},false)]
    #[case(TextDelta {delta:"a".into()},true)]
    #[case(ReasoningDelta {delta:"a".into()},true)]
    #[case(ReasoningStage {stage:"thinking".into()},false)]
    #[case(Usage {usage:Default::default()},false)]
    #[case(ToolCallStart {call_id:String::new(),name:None},false)]
    #[case(ToolCallStart {call_id:"call".into(),name:None},true)]
    #[case(ToolCallDelta {call_id:"call".into(),delta:String::new()},false)]
    #[case(ToolCallDelta {call_id:"call".into(),delta:"{".into()},true)]
    #[case(Done {response:Default::default()},false)]
    fn qualifies_decoded_output(#[case] event: super::NormalizedStreamEvent, #[case] expected: bool) {
        assert_eq!(event.has_output(), expected);
    }
}
