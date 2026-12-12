//! Canonical privacy-safe telemetry projection of [`ThreadEvent`].
//!
//! A host creates [`ProjectionContext`] at the event observation boundary and
//! supplies all identity and time metadata explicitly. Projection schema
//! versioning is independent from the serialized `ThreadEvent` schema.
//!
//! The projected event payload is a strict allowlist: static event and item
//! variant discriminants, typed token usage counts, and numeric durations.
//! It never copies free text, source thread/session/turn/item identifiers,
//! tool names, paths, arguments, results, decisions, costs, or other
//! source-event fields. The UUID in [`ProjectionContext`] is host-supplied
//! observation metadata, not an identifier copied from `ThreadEvent`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{ThreadEvent, ThreadItemDetails, Usage};

/// Semantic version of the telemetry projection, independent of
/// [`crate::EVENT_SCHEMA_VERSION`].
pub const TELEMETRY_PROJECTION_SCHEMA_VERSION: &str = "1.0.0";

/// Source category supplied by the host for the evidence in a projection.
///
/// This records evidence provenance only. It does not assert that an external
/// source is authenticated or authoritative.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceProvenance {
    /// Observed directly by the Diapason runtime.
    Runtime,
    /// Reported by a provider integration.
    Provider,
    /// Reported by a launcher integration.
    Launcher,
    /// Imported from an external evidence source.
    Import,
}

/// Host-owned metadata captured when a [`ThreadEvent`] is observed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectionContext {
    /// UUID assigned by the host to this observation.
    pub event_id: Uuid,
    /// Monotonically increasing sequence assigned by the host per process.
    pub sequence: u64,
    /// Time the canonical event occurred, supplied by the host.
    pub timestamp: DateTime<Utc>,
    /// Time the host observed the event.
    pub observed_timestamp: DateTime<Utc>,
    /// Host-classified source of the evidence.
    pub evidence_provenance: EvidenceProvenance,
}

impl ProjectionContext {
    /// Creates host-supplied metadata for one projected event.
    pub fn new(
        event_id: Uuid,
        sequence: u64,
        timestamp: DateTime<Utc>,
        observed_timestamp: DateTime<Utc>,
        evidence_provenance: EvidenceProvenance,
    ) -> Self {
        Self {
            event_id,
            sequence,
            timestamp,
            observed_timestamp,
            evidence_provenance,
        }
    }
}

/// Stable static discriminant for a [`ThreadEvent`] variant.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ProjectedEventKind {
    /// `thread.started`.
    #[serde(rename = "thread.started")]
    ThreadStarted,
    /// `thread.completed`.
    #[serde(rename = "thread.completed")]
    ThreadCompleted,
    /// `thread.compact_boundary`.
    #[serde(rename = "thread.compact_boundary")]
    ThreadCompactBoundary,
    /// `context.reset`.
    #[serde(rename = "context.reset")]
    ContextReset,
    /// `turn.started`.
    #[serde(rename = "turn.started")]
    TurnStarted,
    /// `turn.completed`.
    #[serde(rename = "turn.completed")]
    TurnCompleted,
    /// `turn.failed`.
    #[serde(rename = "turn.failed")]
    TurnFailed,
    /// `turn.blocked`.
    #[serde(rename = "turn.blocked")]
    TurnBlocked,
    /// `item.started`.
    #[serde(rename = "item.started")]
    ItemStarted,
    /// `item.updated`.
    #[serde(rename = "item.updated")]
    ItemUpdated,
    /// `item.completed`.
    #[serde(rename = "item.completed")]
    ItemCompleted,
    /// `permission.requested`.
    #[serde(rename = "permission.requested")]
    PermissionRequested,
    /// `permission.resolved`.
    #[serde(rename = "permission.resolved")]
    PermissionResolved,
    /// `interjected`.
    #[serde(rename = "interjected")]
    Interjected,
    /// `plan.delta`.
    #[serde(rename = "plan.delta")]
    PlanDelta,
    /// `plan.approval.requested`.
    #[serde(rename = "plan.approval.requested")]
    PlanApprovalRequested,
    /// `plan.approval.resolved`.
    #[serde(rename = "plan.approval.resolved")]
    PlanApprovalResolved,
    /// `error`.
    #[serde(rename = "error")]
    Error,
    /// Forward-compatible unknown event variant.
    #[serde(rename = "unknown")]
    Unknown,
}

impl ProjectedEventKind {
    /// Returns the stable wire name for this event variant.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ThreadStarted => "thread.started",
            Self::ThreadCompleted => "thread.completed",
            Self::ThreadCompactBoundary => "thread.compact_boundary",
            Self::ContextReset => "context.reset",
            Self::TurnStarted => "turn.started",
            Self::TurnCompleted => "turn.completed",
            Self::TurnFailed => "turn.failed",
            Self::TurnBlocked => "turn.blocked",
            Self::ItemStarted => "item.started",
            Self::ItemUpdated => "item.updated",
            Self::ItemCompleted => "item.completed",
            Self::PermissionRequested => "permission.requested",
            Self::PermissionResolved => "permission.resolved",
            Self::Interjected => "interjected",
            Self::PlanDelta => "plan.delta",
            Self::PlanApprovalRequested => "plan.approval.requested",
            Self::PlanApprovalResolved => "plan.approval.resolved",
            Self::Error => "error",
            Self::Unknown => "unknown",
        }
    }
}

impl From<&ThreadEvent> for ProjectedEventKind {
    fn from(event: &ThreadEvent) -> Self {
        match event {
            ThreadEvent::ThreadStarted(_) => Self::ThreadStarted,
            ThreadEvent::ThreadCompleted(_) => Self::ThreadCompleted,
            ThreadEvent::ThreadCompactBoundary(_) => Self::ThreadCompactBoundary,
            ThreadEvent::ContextReset(_) => Self::ContextReset,
            ThreadEvent::TurnStarted(_) => Self::TurnStarted,
            ThreadEvent::TurnCompleted(_) => Self::TurnCompleted,
            ThreadEvent::TurnFailed(_) => Self::TurnFailed,
            ThreadEvent::TurnBlocked(_) => Self::TurnBlocked,
            ThreadEvent::ItemStarted(_) => Self::ItemStarted,
            ThreadEvent::ItemUpdated(_) => Self::ItemUpdated,
            ThreadEvent::ItemCompleted(_) => Self::ItemCompleted,
            ThreadEvent::PermissionRequested(_) => Self::PermissionRequested,
            ThreadEvent::PermissionResolved(_) => Self::PermissionResolved,
            ThreadEvent::Interjected(_) => Self::Interjected,
            ThreadEvent::PlanDelta(_) => Self::PlanDelta,
            ThreadEvent::PlanApprovalRequested(_) => Self::PlanApprovalRequested,
            ThreadEvent::PlanApprovalResolved(_) => Self::PlanApprovalResolved,
            ThreadEvent::Error(_) => Self::Error,
            ThreadEvent::Unknown => Self::Unknown,
        }
    }
}

/// Stable static discriminant for a [`ThreadItemDetails`] variant.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProjectedItemKind {
    /// Agent-authored message item.
    AgentMessage,
    /// Agent-authored plan item.
    Plan,
    /// Reasoning item; its text and stage are excluded.
    Reasoning,
    /// Command execution item.
    CommandExecution,
    /// Tool invocation item.
    ToolInvocation,
    /// Tool output item.
    ToolOutput,
    /// File change item.
    FileChange,
    /// MCP tool call item.
    McpToolCall,
    /// Web search item.
    WebSearch,
    /// Harness lifecycle item.
    Harness,
    /// Error item; its message is excluded.
    Error,
}

impl ProjectedItemKind {
    /// Returns the stable snake-case wire name for this item variant.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AgentMessage => "agent_message",
            Self::Plan => "plan",
            Self::Reasoning => "reasoning",
            Self::CommandExecution => "command_execution",
            Self::ToolInvocation => "tool_invocation",
            Self::ToolOutput => "tool_output",
            Self::FileChange => "file_change",
            Self::McpToolCall => "mcp_tool_call",
            Self::WebSearch => "web_search",
            Self::Harness => "harness",
            Self::Error => "error",
        }
    }
}

/// Typed usage counts copied without recomputing or combining subsets.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectedUsage {
    /// Total input tokens.
    pub input_tokens: u64,
    /// Cached input tokens, a subset of `input_tokens`.
    pub cached_input_tokens: u64,
    /// Cache creation tokens, a subset of `input_tokens`.
    pub cache_creation_tokens: u64,
    /// Output tokens.
    pub output_tokens: u64,
}

impl From<&Usage> for ProjectedUsage {
    fn from(usage: &Usage) -> Self {
        Self {
            input_tokens: usage.input_tokens,
            cached_input_tokens: usage.cached_input_tokens,
            cache_creation_tokens: usage.cache_creation_tokens,
            output_tokens: usage.output_tokens,
        }
    }
}

/// Content-free event fields selected by the projection allowlist.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EventProjection {
    /// Static `ThreadEvent` variant discriminant.
    pub event_kind: ProjectedEventKind,
    /// Static item variant discriminant when the event carries an item.
    pub item_kind: Option<ProjectedItemKind>,
    /// Typed usage counts when the source event reports usage.
    pub usage: Option<ProjectedUsage>,
    /// Duration in milliseconds when the source event reports one.
    pub duration_ms: Option<u64>,
}

/// Versioned, privacy-safe export representation of one canonical event.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThreadEventProjection {
    /// Independent semantic version of this projection schema.
    pub schema_version: String,
    /// UUID assigned by the host at the event observation boundary.
    pub event_id: Uuid,
    /// Per-process sequence assigned by the host.
    pub sequence: u64,
    /// Event time supplied by the host.
    pub timestamp: DateTime<Utc>,
    /// Observation time supplied by the host.
    pub observed_timestamp: DateTime<Utc>,
    /// Evidence source classification supplied by the host.
    pub evidence_provenance: EvidenceProvenance,
    /// Allowlisted projection of the canonical event payload.
    pub event: EventProjection,
}

impl ThreadEventProjection {
    /// Projects an event using explicit metadata from its host observer.
    pub fn new(event: &ThreadEvent, context: ProjectionContext) -> Self {
        Self {
            schema_version: TELEMETRY_PROJECTION_SCHEMA_VERSION.to_owned(),
            event_id: context.event_id,
            sequence: context.sequence,
            timestamp: context.timestamp,
            observed_timestamp: context.observed_timestamp,
            evidence_provenance: context.evidence_provenance,
            event: project_event(event),
        }
    }
}

pub(crate) fn project_event(event: &ThreadEvent) -> EventProjection {
    let item_details = match event {
        ThreadEvent::ItemStarted(item) => Some(&item.item.details),
        ThreadEvent::ItemUpdated(item) => Some(&item.item.details),
        ThreadEvent::ItemCompleted(item) => Some(&item.item.details),
        _ => None,
    };

    let item_kind = item_details.map(item_kind);
    let usage = match event {
        ThreadEvent::ThreadCompleted(event) => Some(ProjectedUsage::from(&event.usage)),
        ThreadEvent::TurnCompleted(event) => Some(ProjectedUsage::from(&event.usage)),
        ThreadEvent::TurnFailed(event) => event.usage.as_ref().map(ProjectedUsage::from),
        ThreadEvent::TurnBlocked(event) => event.usage.as_ref().map(ProjectedUsage::from),
        _ => None,
    };
    let duration_ms = match event {
        ThreadEvent::PermissionResolved(event) => Some(event.wait_ms),
        ThreadEvent::ItemStarted(_) | ThreadEvent::ItemUpdated(_) | ThreadEvent::ItemCompleted(_) => {
            item_details.and_then(harness_duration)
        }
        _ => None,
    };

    EventProjection {
        event_kind: ProjectedEventKind::from(event),
        item_kind,
        usage,
        duration_ms,
    }
}

fn item_kind(details: &ThreadItemDetails) -> ProjectedItemKind {
    match details {
        ThreadItemDetails::AgentMessage(_) => ProjectedItemKind::AgentMessage,
        ThreadItemDetails::Plan(_) => ProjectedItemKind::Plan,
        ThreadItemDetails::Reasoning(_) => ProjectedItemKind::Reasoning,
        ThreadItemDetails::CommandExecution(_) => ProjectedItemKind::CommandExecution,
        ThreadItemDetails::ToolInvocation(_) => ProjectedItemKind::ToolInvocation,
        ThreadItemDetails::ToolOutput(_) => ProjectedItemKind::ToolOutput,
        ThreadItemDetails::FileChange(_) => ProjectedItemKind::FileChange,
        ThreadItemDetails::McpToolCall(_) => ProjectedItemKind::McpToolCall,
        ThreadItemDetails::WebSearch(_) => ProjectedItemKind::WebSearch,
        ThreadItemDetails::Harness(_) => ProjectedItemKind::Harness,
        ThreadItemDetails::Error(_) => ProjectedItemKind::Error,
    }
}

fn harness_duration(details: &ThreadItemDetails) -> Option<u64> {
    match details {
        ThreadItemDetails::Harness(harness) => harness.duration_ms,
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};
    use rstest::rstest;
    use serde_json::Value;

    use super::*;
    use crate::{
        AgentMessageItem, CommandExecutionItem, CommandExecutionStatus, CompactionMode, CompactionTrigger,
        ContextResetEvent, ContextResetTrigger, ErrorItem, FileChangeItem, FileUpdateChange, HarnessEventItem,
        HarnessEventKind, InterjectedEvent, InterjectionSource, ItemCompletedEvent, ItemStartedEvent, ItemUpdatedEvent,
        McpToolCallItem, McpToolCallStatus, PatchApplyStatus, PatchChangeKind, PermissionDecision,
        PermissionRequestedEvent, PermissionResolvedEvent, PlanApprovalDecision, PlanApprovalRequestedEvent,
        PlanApprovalResolvedEvent, PlanDeltaEvent, PlanItem, ReasoningItem, RedirectKind, ThreadCompactBoundaryEvent,
        ThreadCompletedEvent, ThreadCompletionSubtype, ThreadErrorEvent, ThreadItem, ThreadStartedEvent,
        ToolCallStatus, ToolInvocationItem, ToolOutcome, ToolOutputItem, TurnBlockedEvent, TurnCompletedEvent,
        TurnFailedEvent, TurnStartedEvent, Usage, WebSearchItem,
    };

    const PRIVATE_TEXT: &str = "private-projection-canary";

    fn context() -> ProjectionContext {
        ProjectionContext::new(
            Uuid::from_u128(0x1234),
            9,
            Utc.with_ymd_and_hms(2026, 12, 12, 12, 0, 0)
                .single()
                .expect("valid event timestamp"),
            Utc.with_ymd_and_hms(2026, 12, 12, 12, 0, 1)
                .single()
                .expect("valid observation timestamp"),
            EvidenceProvenance::Runtime,
        )
    }

    fn sample_usage() -> Usage {
        Usage {
            input_tokens: 1_000,
            cached_input_tokens: 200,
            cache_creation_tokens: 50,
            output_tokens: 300,
        }
    }

    fn all_event_variants() -> Vec<(ThreadEvent, ProjectedEventKind)> {
        let private = || PRIVATE_TEXT.to_owned();
        let usage = sample_usage();
        vec![
            (
                ThreadEvent::ThreadStarted(ThreadStartedEvent { thread_id: "private-thread-id".to_owned() }),
                ProjectedEventKind::ThreadStarted,
            ),
            (
                ThreadEvent::ThreadCompleted(ThreadCompletedEvent {
                    thread_id: "private-thread-id".to_owned(),
                    session_id: "private-session-id".to_owned(),
                    subtype: ThreadCompletionSubtype::Success,
                    outcome_code: private(),
                    result: Some(private()),
                    stop_reason: Some(private()),
                    usage: usage.clone(),
                    total_cost_usd: Some(serde_json::Number::from(12345)),
                    num_turns: 1,
                }),
                ProjectedEventKind::ThreadCompleted,
            ),
            (
                ThreadEvent::ThreadCompactBoundary(ThreadCompactBoundaryEvent {
                    thread_id: "private-thread-id".to_owned(),
                    trigger: CompactionTrigger::Manual,
                    mode: CompactionMode::Local,
                    original_message_count: 3,
                    compacted_message_count: 2,
                    history_artefact_path: Some(private()),
                    previous_segment_id: Some(private()),
                    new_segment_id: Some(private()),
                    previous_prefix_hash: Some(private()),
                    new_prefix_hash: Some(private()),
                    previous_catalogue_hash: Some(private()),
                    new_catalogue_hash: Some(private()),
                }),
                ProjectedEventKind::ThreadCompactBoundary,
            ),
            (
                ThreadEvent::ContextReset(ContextResetEvent {
                    thread_id: "private-thread-id".to_owned(),
                    turn_id: "private-turn-id".to_owned(),
                    trigger: ContextResetTrigger::PlanApproval,
                    plan_preserved: true,
                    previous_context_usage_percent: 70,
                    tool_budget_reset: true,
                }),
                ProjectedEventKind::ContextReset,
            ),
            (ThreadEvent::TurnStarted(TurnStartedEvent::default()), ProjectedEventKind::TurnStarted),
            (
                ThreadEvent::TurnCompleted(TurnCompletedEvent { usage: usage.clone() }),
                ProjectedEventKind::TurnCompleted,
            ),
            (
                ThreadEvent::TurnFailed(TurnFailedEvent { message: private(), usage: Some(usage.clone()) }),
                ProjectedEventKind::TurnFailed,
            ),
            (
                ThreadEvent::TurnBlocked(TurnBlockedEvent {
                    message: private(),
                    last_tool: Some(private()),
                    blocked_streak: 2,
                    blocked_total: 3,
                    consecutive_cap: 4,
                    total_cap: 5,
                    recovery_active: false,
                    usage: Some(usage),
                }),
                ProjectedEventKind::TurnBlocked,
            ),
            (
                ThreadEvent::ItemStarted(ItemStartedEvent {
                    item: ThreadItem {
                        id: "private-item-id".to_owned(),
                        details: ThreadItemDetails::AgentMessage(AgentMessageItem { text: private() }),
                    },
                }),
                ProjectedEventKind::ItemStarted,
            ),
            (
                ThreadEvent::ItemUpdated(ItemUpdatedEvent {
                    item: ThreadItem {
                        id: "private-item-id".to_owned(),
                        details: ThreadItemDetails::Plan(PlanItem { text: private() }),
                    },
                }),
                ProjectedEventKind::ItemUpdated,
            ),
            (
                ThreadEvent::ItemCompleted(ItemCompletedEvent {
                    item: ThreadItem {
                        id: "private-item-id".to_owned(),
                        details: ThreadItemDetails::Harness(HarnessEventItem {
                            event: HarnessEventKind::EvaluationPassed,
                            message: Some(private()),
                            command: Some(private()),
                            path: Some(private()),
                            exit_code: Some(0),
                            attempt: Some(1),
                            error_category: Some(private()),
                            duration_ms: Some(42),
                        }),
                    },
                }),
                ProjectedEventKind::ItemCompleted,
            ),
            (
                ThreadEvent::PermissionRequested(PermissionRequestedEvent { tool_name: private() }),
                ProjectedEventKind::PermissionRequested,
            ),
            (
                ThreadEvent::PermissionResolved(PermissionResolvedEvent {
                    tool_name: private(),
                    decision: PermissionDecision::Allow,
                    wait_ms: 12,
                }),
                ProjectedEventKind::PermissionResolved,
            ),
            (
                ThreadEvent::Interjected(InterjectedEvent {
                    source: InterjectionSource::Direct,
                    image_count: 2,
                    redirect_kind: RedirectKind::Interjection,
                }),
                ProjectedEventKind::Interjected,
            ),
            (
                ThreadEvent::PlanDelta(PlanDeltaEvent {
                    thread_id: private(),
                    turn_id: private(),
                    item_id: private(),
                    delta: private(),
                }),
                ProjectedEventKind::PlanDelta,
            ),
            (
                ThreadEvent::PlanApprovalRequested(PlanApprovalRequestedEvent {
                    thread_id: private(),
                    turn_id: private(),
                    plan_file: Some(private()),
                }),
                ProjectedEventKind::PlanApprovalRequested,
            ),
            (
                ThreadEvent::PlanApprovalResolved(PlanApprovalResolvedEvent {
                    thread_id: private(),
                    turn_id: private(),
                    decision: PlanApprovalDecision::Execute,
                    automatic: false,
                }),
                ProjectedEventKind::PlanApprovalResolved,
            ),
            (ThreadEvent::Error(ThreadErrorEvent { message: private() }), ProjectedEventKind::Error),
            (ThreadEvent::Unknown, ProjectedEventKind::Unknown),
        ]
    }

    fn all_item_variants() -> Vec<(ThreadItemDetails, ProjectedItemKind)> {
        let private = || PRIVATE_TEXT.to_owned();
        vec![
            (
                ThreadItemDetails::AgentMessage(AgentMessageItem { text: private() }),
                ProjectedItemKind::AgentMessage,
            ),
            (ThreadItemDetails::Plan(PlanItem { text: private() }), ProjectedItemKind::Plan),
            (
                ThreadItemDetails::Reasoning(ReasoningItem { text: private(), stage: Some(private()) }),
                ProjectedItemKind::Reasoning,
            ),
            (
                ThreadItemDetails::CommandExecution(Box::new(CommandExecutionItem {
                    command: private(),
                    arguments: Some(serde_json::json!({"secret": PRIVATE_TEXT})),
                    aggregated_output: private(),
                    exit_code: Some(1),
                    status: CommandExecutionStatus::Failed,
                })),
                ProjectedItemKind::CommandExecution,
            ),
            (
                ThreadItemDetails::ToolInvocation(ToolInvocationItem {
                    tool_name: private(),
                    arguments: Some(serde_json::json!({"secret": PRIVATE_TEXT})),
                    tool_call_id: Some(private()),
                    status: ToolCallStatus::Failed,
                    outcome: Some(ToolOutcome::Error),
                }),
                ProjectedItemKind::ToolInvocation,
            ),
            (
                ThreadItemDetails::ToolOutput(ToolOutputItem {
                    call_id: private(),
                    tool_call_id: Some(private()),
                    spool_path: Some(private()),
                    output: private(),
                    exit_code: Some(1),
                    status: ToolCallStatus::Failed,
                }),
                ProjectedItemKind::ToolOutput,
            ),
            (
                ThreadItemDetails::FileChange(Box::new(FileChangeItem {
                    changes: vec![FileUpdateChange { path: private(), kind: PatchChangeKind::Update }],
                    status: PatchApplyStatus::Completed,
                })),
                ProjectedItemKind::FileChange,
            ),
            (
                ThreadItemDetails::McpToolCall(McpToolCallItem {
                    tool_name: private(),
                    arguments: Some(serde_json::json!({"secret": PRIVATE_TEXT})),
                    result: Some(private()),
                    status: Some(McpToolCallStatus::Completed),
                }),
                ProjectedItemKind::McpToolCall,
            ),
            (
                ThreadItemDetails::WebSearch(WebSearchItem {
                    query: private(),
                    provider: Some(private()),
                    results: Some(vec![private()]),
                }),
                ProjectedItemKind::WebSearch,
            ),
            (
                ThreadItemDetails::Harness(HarnessEventItem {
                    event: HarnessEventKind::VerificationFailed,
                    message: Some(private()),
                    command: Some(private()),
                    path: Some(private()),
                    exit_code: Some(1),
                    attempt: Some(2),
                    error_category: Some(private()),
                    duration_ms: Some(53),
                }),
                ProjectedItemKind::Harness,
            ),
            (ThreadItemDetails::Error(ErrorItem { message: private() }), ProjectedItemKind::Error),
        ]
    }

    #[rstest]
    #[case::all_current_event_variants(all_event_variants())]
    fn projects_every_event_to_its_static_discriminant(#[case] events: Vec<(ThreadEvent, ProjectedEventKind)>) {
        for (event, expected_kind) in events {
            let projection = ThreadEventProjection::new(&event, context());
            assert_eq!(projection.event.event_kind, expected_kind);
            assert_eq!(projection.event.event_kind.as_str(), expected_kind.as_str());
        }
    }

    #[rstest]
    #[case::all_current_item_variants(all_item_variants())]
    fn projects_every_item_to_its_static_discriminant(#[case] items: Vec<(ThreadItemDetails, ProjectedItemKind)>) {
        for (details, expected_kind) in items {
            let event = ThreadEvent::ItemCompleted(ItemCompletedEvent {
                item: ThreadItem { id: "private-item-id".to_owned(), details },
            });
            let projection = ThreadEventProjection::new(&event, context());
            assert_eq!(projection.event.item_kind, Some(expected_kind));
        }
    }

    #[rstest]
    #[case::thread_completed(ThreadEvent::ThreadCompleted(ThreadCompletedEvent {
        thread_id: "private-thread".to_owned(), session_id: "private-session".to_owned(),
        subtype: ThreadCompletionSubtype::Success, outcome_code: "private".to_owned(),
        result: None, stop_reason: None, usage: sample_usage(), total_cost_usd: None, num_turns: 1,
    }))]
    #[case::turn_completed(ThreadEvent::TurnCompleted(TurnCompletedEvent { usage: sample_usage() }))]
    #[case::turn_failed(ThreadEvent::TurnFailed(TurnFailedEvent {
        message: "private".to_owned(), usage: Some(sample_usage()),
    }))]
    #[case::turn_blocked(ThreadEvent::TurnBlocked(TurnBlockedEvent {
        message: "private".to_owned(), last_tool: None, blocked_streak: 0, blocked_total: 0,
        consecutive_cap: 0, total_cap: 0, recovery_active: false, usage: Some(sample_usage()),
    }))]
    fn preserves_typed_usage_counts_without_recombining_subsets(#[case] event: ThreadEvent) {
        let projection = ThreadEventProjection::new(&event, context());
        assert_eq!(
            projection.event.usage,
            Some(ProjectedUsage {
                input_tokens: 1_000,
                cached_input_tokens: 200,
                cache_creation_tokens: 50,
                output_tokens: 300,
            })
        );
    }

    #[rstest]
    #[case::runtime(EvidenceProvenance::Runtime, "runtime")]
    #[case::provider(EvidenceProvenance::Provider, "provider")]
    #[case::launcher(EvidenceProvenance::Launcher, "launcher")]
    #[case::import(EvidenceProvenance::Import, "import")]
    fn evidence_provenance_uses_stable_typed_values(#[case] value: EvidenceProvenance, #[case] expected: &str) {
        assert_eq!(serde_json::to_value(value).expect("provenance should serialize"), expected);
    }

    #[rstest]
    #[case::permission_wait(ThreadEvent::PermissionResolved(PermissionResolvedEvent {
        tool_name: "private-tool".to_owned(), decision: PermissionDecision::Deny, wait_ms: 27,
    }), Some(27))]
    #[case::item_started_harness_duration(ThreadEvent::ItemStarted(ItemStartedEvent {
        item: ThreadItem {
            id: "private-item".to_owned(),
            details: ThreadItemDetails::Harness(HarnessEventItem {
                event: HarnessEventKind::ToolLatencyRecorded, message: None, command: None,
                path: None, exit_code: None, attempt: None, error_category: None, duration_ms: Some(31),
            }),
        },
    }), Some(31))]
    #[case::harness_duration(ThreadEvent::ItemUpdated(ItemUpdatedEvent {
        item: ThreadItem {
            id: "private-item".to_owned(),
            details: ThreadItemDetails::Harness(HarnessEventItem {
                event: HarnessEventKind::ToolLatencyRecorded, message: None, command: None,
                path: None, exit_code: None, attempt: None, error_category: None, duration_ms: Some(31),
            }),
        },
    }), Some(31))]
    #[case::item_completed_harness_duration(ThreadEvent::ItemCompleted(ItemCompletedEvent {
        item: ThreadItem {
            id: "private-item".to_owned(),
            details: ThreadItemDetails::Harness(HarnessEventItem {
                event: HarnessEventKind::ToolLatencyRecorded, message: None, command: None,
                path: None, exit_code: None, attempt: None, error_category: None, duration_ms: Some(31),
            }),
        },
    }), Some(31))]
    #[case::other_numbers_are_not_durations(ThreadEvent::Interjected(InterjectedEvent {
        source: InterjectionSource::Queue, image_count: 8, redirect_kind: RedirectKind::Interjection,
    }), None)]
    fn projects_only_explicit_numeric_durations(#[case] event: ThreadEvent, #[case] expected: Option<u64>) {
        let projection = ThreadEventProjection::new(&event, context());
        assert_eq!(projection.event.duration_ms, expected);
    }

    #[rstest]
    #[case::all_event_and_item_fields(all_event_variants())]
    fn serialized_projection_excludes_source_text_and_identifiers(
        #[case] events: Vec<(ThreadEvent, ProjectedEventKind)>,
    ) {
        for (event, _) in events {
            let value = serde_json::to_value(ThreadEventProjection::new(&event, context()))
                .expect("projection should serialize");
            assert_eq!(value.as_object().expect("record object").len(), 7);
            assert_eq!(value["event"].as_object().expect("event object").len(), 4);
            assert!(!value.to_string().contains("private"), "projection leaked source data: {value}");
        }
        for (details, _) in all_item_variants() {
            let event = ThreadEvent::ItemCompleted(ItemCompletedEvent {
                item: ThreadItem { id: "private-item-id".to_owned(), details },
            });
            let value = serde_json::to_value(ThreadEventProjection::new(&event, context()))
                .expect("item projection should serialize");
            assert_eq!(value.as_object().expect("record object").len(), 7);
            assert_eq!(value["event"].as_object().expect("event object").len(), 4);
            assert!(!value.to_string().contains("private"), "projection leaked item data: {value}");
        }
    }

    #[test]
    fn projection_preserves_explicit_host_context_and_independent_version() {
        let event = ThreadEvent::ThreadStarted(ThreadStartedEvent { thread_id: "private-thread-id".to_owned() });
        let context = context();
        let expected_context = context.clone();
        let projection = ThreadEventProjection::new(&event, context);

        assert_eq!(projection.schema_version, TELEMETRY_PROJECTION_SCHEMA_VERSION);
        assert_ne!(projection.schema_version, crate::EVENT_SCHEMA_VERSION);
        assert_eq!(projection.event_id, expected_context.event_id);
        assert_eq!(projection.sequence, expected_context.sequence);
        assert_eq!(projection.timestamp, expected_context.timestamp);
        assert_eq!(projection.observed_timestamp, expected_context.observed_timestamp);
        assert_eq!(projection.evidence_provenance, EvidenceProvenance::Runtime);

        let serialized = serde_json::to_value(&projection).expect("projection should serialize");
        assert_eq!(serialized["evidence_provenance"], "runtime");
        assert_eq!(serialized["event"]["event_kind"], "thread.started");
        assert_eq!(serialized["schema_version"], TELEMETRY_PROJECTION_SCHEMA_VERSION);
        assert_eq!(serialized["sequence"], 9);
        assert_eq!(serialized["event_id"], expected_context.event_id.to_string());
        assert_eq!(serialized["timestamp"], "2026-12-12T12:00:00Z");
        assert_eq!(serialized["observed_timestamp"], "2026-12-12T12:00:01Z");
    }

    #[test]
    fn projection_record_round_trips_without_source_event_data() {
        let source = ThreadEvent::PlanDelta(PlanDeltaEvent {
            thread_id: "private-thread-id".to_owned(),
            turn_id: "private-turn-id".to_owned(),
            item_id: "private-item-id".to_owned(),
            delta: PRIVATE_TEXT.to_owned(),
        });
        let projection = ThreadEventProjection::new(&source, context());
        let payload = serde_json::to_string(&projection).expect("projection should serialize");
        let restored: ThreadEventProjection = serde_json::from_str(&payload).expect("projection should deserialize");

        assert_eq!(restored, projection);
        let value: Value = serde_json::from_str(&payload).expect("serialized projection should be JSON");
        assert_eq!(value["event"]["event_kind"], "plan.delta");
        assert!(value["event"].get("item_kind").is_some_and(Value::is_null));
        assert!(!payload.contains(PRIVATE_TEXT));
    }
}
