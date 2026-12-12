//! Structured tool execution errors shared by the whole registry.
//!
//! Defines [`ToolExecutionError`] and its [`ToolErrorType`] taxonomy, the JSON
//! `details` payloads surfaced to the model, and the mapping onto
//! [`diapason_commons::ErrorCategory`] and retry policy decisions. Executors
//! return these values so that callers, the circuit breaker, and users see the
//! same classification regardless of which tool produced the failure.

use anyhow::Error;
use diapason_commons::ErrorCategory;
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Value, json};
use std::borrow::Cow;
use tracing::debug;

use crate::retry::{RetryDecision, RetryPolicy, RetryPolicyCoreExt};
use crate::tools::tool_intent::is_command_tool;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ToolErrorDebugContext {
    pub surface: Option<String>,
    pub attempt: Option<u32>,
    pub invocation_id: Option<String>,
    pub metadata: Vec<(String, String)>,
}

/// Typed classification of a `write_stdin` continuation whose exec session
/// has already terminated.
///
/// This is the internal policy representation. [`ToolExecutionError::details`]
/// is only the client-facing rendering of the same state. The wire envelope
/// carries this typed value alongside that rendering, so a JSON round trip
/// restores the classification through serde and policy never parses
/// `details`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaleExecSession {
    /// Identifier the caller supplied for the terminated session.
    pub session_id: String,
    /// Whether the input write completed before the session was lost.
    pub input_delivered: bool,
}

impl StaleExecSession {
    /// Render the client-facing `details` payload for this classification.
    fn to_details(&self) -> Value {
        let mut details = json!({
            "reason": STALE_EXEC_SESSION_REASON,
            "session_id": self.session_id,
            "next_action": "Start a new exec_command and use the returned session ID."
        });
        if self.input_delivered {
            details["input_delivered"] = json!(true);
        }
        details
    }
}

/// Whether a failed call could already have caused an external effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DispatchEffect {
    #[default]
    PreDispatch,
    UnknownAfterDispatch,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ToolExecutionError {
    /// Internal retry guard; compatibility JSON does not carry this state.
    #[serde(skip)]
    pub dispatch_effect: DispatchEffect,
    pub tool_name: String,
    pub error_type: ToolErrorType,
    pub category: ErrorCategory,
    pub message: String,
    pub retryable: bool,
    pub is_recoverable: bool,
    pub recovery_suggestions: Vec<Cow<'static, str>>,
    pub retry_delay_ms: Option<u64>,
    pub retry_after_ms: Option<u64>,
    pub circuit_breaker_impact: bool,
    pub partial_state_possible: bool,
    pub rollback_performed: bool,
    pub debug_context: Option<ToolErrorDebugContext>,
    pub original_error: Option<String>,
    /// Explicit client-facing payload attached with [`Self::with_details`].
    ///
    /// A stale-session classification is rendered on demand instead of being
    /// stored here, so this field never carries policy state. The manual
    /// [`Serialize`] implementation emits `details` only when
    /// [`Self::rendered_details`] yields a payload.
    #[serde(default)]
    pub details: Option<Value>,
    /// Typed stale-session classification.
    ///
    /// Serialized as its own envelope field so a round trip restores policy
    /// state without reading the client-facing [`Self::details`] rendering.
    #[serde(default)]
    pub stale_exec_session: Option<StaleExecSession>,
}

impl Serialize for ToolExecutionError {
    /// Serializes every field, adding rendered `details` and any typed
    /// stale-session state.
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("tool_name", &self.tool_name)?;
        map.serialize_entry("error_type", &self.error_type)?;
        map.serialize_entry("category", &self.category)?;
        map.serialize_entry("message", &self.message)?;
        map.serialize_entry("retryable", &self.retryable)?;
        map.serialize_entry("is_recoverable", &self.is_recoverable)?;
        map.serialize_entry("recovery_suggestions", &self.recovery_suggestions)?;
        map.serialize_entry("retry_delay_ms", &self.retry_delay_ms)?;
        map.serialize_entry("retry_after_ms", &self.retry_after_ms)?;
        map.serialize_entry("circuit_breaker_impact", &self.circuit_breaker_impact)?;
        map.serialize_entry("partial_state_possible", &self.partial_state_possible)?;
        map.serialize_entry("rollback_performed", &self.rollback_performed)?;
        map.serialize_entry("debug_context", &self.debug_context)?;
        map.serialize_entry("original_error", &self.original_error)?;
        if let Some(details) = self.rendered_details() {
            map.serialize_entry("details", &details)?;
        }
        if let Some(classified) = &self.stale_exec_session {
            map.serialize_entry("stale_exec_session", classified)?;
        }
        map.end()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolErrorType {
    InvalidParameters,
    ToolNotFound,
    PermissionDenied,
    ResourceNotFound,
    NetworkError,
    Timeout,
    ExecutionError,
    PolicyViolation,
}

impl ToolErrorType {
    /// Return the error type as a static string for serialization.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::InvalidParameters => "InvalidParameters",
            Self::ToolNotFound => "ToolNotFound",
            Self::PermissionDenied => "PermissionDenied",
            Self::ResourceNotFound => "ResourceNotFound",
            Self::NetworkError => "NetworkError",
            Self::Timeout => "Timeout",
            Self::ExecutionError => "ExecutionError",
            Self::PolicyViolation => "PolicyViolation",
        }
    }
}

impl ToolExecutionError {
    #[inline]
    #[must_use]
    pub fn new(tool_name: impl Into<String>, error_type: ToolErrorType, message: impl Into<String>) -> Self {
        Self::from_parts(tool_name.into(), ErrorCategory::from(error_type), error_type, message.into())
    }

    /// Construct from a full-fidelity `ErrorCategory`, deriving the lossy
    /// `error_type` view from it. Prefer this over [`Self::new`] when the
    /// category came from `diapason_commons::classify_anyhow_error` /
    /// `classify_error_message`, so distinctions such as `RateLimit` vs
    /// `Network` are preserved on the struct.
    #[must_use]
    fn from_category(tool_name: impl Into<String>, category: ErrorCategory, message: impl Into<String>) -> Self {
        Self::from_parts(tool_name.into(), category, ToolErrorType::from(category), message.into())
    }

    /// Assemble an error and derive its recovery guidance from the category.
    fn from_parts(tool_name: String, category: ErrorCategory, error_type: ToolErrorType, message: String) -> Self {
        let (retryable, is_recoverable, recovery_suggestions) =
            generate_recovery_info(tool_name.as_str(), category, error_type);

        Self {
            dispatch_effect: DispatchEffect::PreDispatch,
            tool_name,
            error_type,
            category,
            message,
            retryable,
            is_recoverable,
            recovery_suggestions,
            retry_delay_ms: None,
            retry_after_ms: None,
            circuit_breaker_impact: category.should_trip_circuit_breaker(),
            partial_state_possible: false,
            rollback_performed: false,
            debug_context: None,
            original_error: None,
            details: None,
            stale_exec_session: None,
        }
    }

    #[inline]
    #[must_use]
    pub fn with_original_error(
        tool_name: impl Into<String>,
        error_type: ToolErrorType,
        message: impl Into<String>,
        original_error: impl Into<String>,
    ) -> Self {
        let mut error = Self::new(tool_name, error_type, message);
        error.original_error = Some(original_error.into());
        error
    }

    #[must_use]
    pub fn from_anyhow(
        tool_name: impl Into<String>,
        error: &Error,
        attempt_index: u32,
        partial_state_possible: bool,
        rollback_performed: bool,
        surface: Option<&str>,
    ) -> Self {
        let tool_name = tool_name.into();
        // Classify exactly once into the canonical category; the wire-visible
        // `error_type` is derived from it inside `from_category`.
        let category = diapason_commons::classify_anyhow_error(error);
        let mut structured = Self::from_category(tool_name.clone(), category, error.to_string());
        structured.original_error = Some(format!("{error:#}"));
        structured =
            RetryPolicy::default().apply_to_tool_execution_error(structured, attempt_index, Some(tool_name.as_str()));
        structured.partial_state_possible = partial_state_possible;
        structured.rollback_performed = rollback_performed;
        structured = apply_explicit_error_state(structured, tool_name.as_str(), error);
        if let Some(surface) = surface {
            structured = structured.with_surface(surface);
        }
        structured
    }

    #[must_use]
    pub fn policy_violation(tool_name: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(tool_name, ToolErrorType::PolicyViolation, message)
    }

    #[must_use]
    pub fn with_retry_decision(mut self, decision: RetryDecision) -> Self {
        self.category = decision.category;
        // Keep the derived view in lockstep with the authoritative category.
        // `ToolErrorType::from` is the identity on every ToolErrorType ->
        // ErrorCategory -> ToolErrorType round trip, so this only changes
        // `error_type` when the decision actually recategorized the error.
        self.error_type = ToolErrorType::from(decision.category);
        self.retryable = decision.retryable;
        self.retry_delay_ms = decision.delay.map(|delay| delay.as_millis() as u64);
        self.retry_after_ms = decision.retry_after.map(|delay| delay.as_millis() as u64);
        self.circuit_breaker_impact = decision.category.should_trip_circuit_breaker();
        self
    }

    #[must_use]
    pub fn with_partial_state(mut self, partial_state_possible: bool, rollback_performed: bool) -> Self {
        self.partial_state_possible = partial_state_possible;
        self.rollback_performed = rollback_performed;
        self
    }

    #[must_use]
    pub fn with_surface(mut self, surface: impl Into<String>) -> Self {
        let debug = self.debug_context.get_or_insert_with(ToolErrorDebugContext::default);
        debug.surface = Some(surface.into());
        self
    }

    #[must_use]
    pub fn with_attempt(mut self, attempt: u32) -> Self {
        let debug = self.debug_context.get_or_insert_with(ToolErrorDebugContext::default);
        debug.attempt = Some(attempt);
        self
    }

    #[must_use]
    pub fn with_invocation_id(mut self, invocation_id: impl Into<String>) -> Self {
        let debug = self.debug_context.get_or_insert_with(ToolErrorDebugContext::default);
        debug.invocation_id = Some(invocation_id.into());
        self
    }

    #[must_use]
    pub fn with_debug_metadata(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        let debug = self.debug_context.get_or_insert_with(ToolErrorDebugContext::default);
        debug.metadata.push((key.into(), value.into()));
        self
    }

    /// Attach a structured `details` payload to the error.
    ///
    /// The CLI renders only the message, while MCP and ACP clients consume
    /// `details`. Attaching a payload lets a machine-readable diagnostic reach
    /// a model-visible caller without changing what a human sees.
    #[must_use]
    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    /// Client-facing `details` payload, rendered on demand.
    ///
    /// An explicit [`Self::with_details`] payload wins. Otherwise a typed
    /// stale-session classification is rendered here, so the wire payload is
    /// built only when the error is serialized for a caller.
    #[must_use]
    pub fn rendered_details(&self) -> Option<Value> {
        self.details
            .clone()
            .or_else(|| self.stale_exec_session.as_ref().map(StaleExecSession::to_details))
    }

    /// Classify whether a failed tool call may have left partial state behind.
    ///
    /// A stale `write_stdin` continuation and an `apply_patch` rejection both
    /// report their own explicit recovery outcome, so they are excluded from
    /// the generic mutation heuristic.
    #[must_use]
    pub fn with_tool_call_context(mut self, tool_name: &str, args: &Value) -> Self {
        self.tool_name = tool_name.to_string();

        if tool_name == crate::config::constants::tools::APPLY_PATCH {
            return self;
        }
        // Returning `self` preserves the explicit classification set by
        // `apply_explicit_error_state`. In particular, a session lost after the
        // input write keeps `partial_state_possible = true` instead of being
        // overwritten here by the generic command heuristic.
        if tool_name == crate::config::constants::tools::WRITE_STDIN && self.stale_exec_session.is_some() {
            return self;
        }

        let intent = crate::tools::tool_intent::classify_tool_intent(tool_name, args);
        if intent.mutating || is_command_tool(tool_name) {
            self.partial_state_possible = true;
        }

        self
    }

    #[must_use]
    pub fn attempts_made(&self) -> Option<u32> {
        self.debug_context.as_ref().and_then(|context| context.attempt)
    }

    /// Summarizes prior retries and any recommended wait for the user.
    #[must_use]
    pub fn retry_summary(&self) -> Option<String> {
        let retry_count = self.attempts_made().map(|attempts| attempts.saturating_sub(1)).unwrap_or(0);

        let mut summary = if matches!(self.category, ErrorCategory::CircuitOpen) {
            Some("The service is pausing new calls after repeated transient failures.".to_string())
        } else if retry_count > 0 {
            let suffix = if retry_count == 1 { "" } else { "s" };
            Some(format!("Retried {retry_count} time{suffix} before failing."))
        } else {
            None
        };

        if let Some(delay_ms) = self.retry_after_ms.or(self.retry_delay_ms) {
            let delay = format_retry_delay(delay_ms);
            match summary.as_mut() {
                Some(existing) => {
                    existing.push(' ');
                    existing.push_str("Recommended wait: ");
                    existing.push_str(&delay);
                    existing.push('.');
                }
                None => {
                    summary = Some(format!("Recommended wait: {delay}."));
                }
            }
        }

        summary
    }

    #[must_use]
    pub fn user_message(&self) -> String {
        let mut message = format!("[{}] {}", self.category.user_label(), self.message);

        if self.rollback_performed {
            message.push_str(" Any partial changes were rolled back.");
        } else if self.partial_state_possible {
            message.push_str(" Partial changes may still exist.");
        }

        if let Some(retry_summary) = self.retry_summary() {
            message.push(' ');
            message.push_str(&retry_summary);
        }

        if let Some(next_action) = self.recovery_suggestions.first() {
            message.push_str(" Next: ");
            message.push_str(next_action.as_ref());
        }

        message
    }

    #[must_use]
    pub fn retry_delay(&self) -> Option<std::time::Duration> {
        self.retry_delay_ms.map(std::time::Duration::from_millis)
    }

    #[must_use]
    pub fn retry_after(&self) -> Option<std::time::Duration> {
        self.retry_after_ms.map(std::time::Duration::from_millis)
    }

    #[must_use]
    pub fn from_tool_output(output: &Value) -> Option<Self> {
        let error_payload = output.get("error")?;
        Self::from_error_payload(error_payload)
    }

    #[must_use]
    pub fn from_error_payload(error_payload: &Value) -> Option<Self> {
        if let Some(inner) = error_payload.get("error") {
            return Self::from_error_payload(inner);
        }

        if error_payload.is_object() && error_payload.get("message").is_some() {
            // Single source of truth: deserialize via serde. The previous
            // implementation hand-built the error struct from individual
            // fields, which silently dropped any new field that was added to
            // `ToolExecutionError` (it would fall through to `Self::new`'s
            // default for that field, which could be subtly wrong).
            //
            // `serde_json::from_value` honours every `#[serde(default)]` on
            // the struct, so a partial payload still reconstructs safely.
            if let Ok(structured) = serde_json::from_value::<Self>(error_payload.clone()) {
                return Some(structured);
            }

            // Last-resort fallback: pull out the minimum fields needed to
            // construct a usable error. This branch only fires when the
            // payload is malformed (e.g. wrong type for `category`).
            let tool_name = error_payload.get("tool_name").and_then(Value::as_str).unwrap_or("tool");
            let message = error_payload
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Unknown tool execution error");
            let category = error_payload
                .get("category")
                .and_then(|value| serde_json::from_value(value.clone()).ok())
                .unwrap_or_else(|| diapason_commons::classify_error_message(message));
            let error_type = error_payload
                .get("error_type")
                .and_then(Value::as_str)
                .map(parse_error_type)
                .unwrap_or_else(|| ToolErrorType::from(category));
            let mut structured = Self::new(tool_name.to_string(), error_type, message.to_string());
            structured.category = category;
            structured.original_error = error_payload
                .get("original_error")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            return Some(structured);
        }

        error_payload.as_str().map(|message| {
            let category = diapason_commons::classify_error_message(message);
            Self::new("tool".to_string(), ToolErrorType::from(category), message.to_string())
        })
    }

    /// Serialize the error into the canonical tool-output envelope.
    ///
    /// The envelope carries the client-facing `details` rendering and, when a
    /// stale session was classified, the same state as a typed field. A round
    /// trip therefore restores policy state through serde rather than by
    /// parsing `details`.
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        let mut error = json!({
                "tool_name": self.tool_name,
                "error_type": self.error_type.as_str(),
                "category": self.category,
                "message": self.message,
                "retryable": self.retryable,
                "is_recoverable": self.is_recoverable,
                "recovery_suggestions": self.recovery_suggestions,
                "retry_delay_ms": self.retry_delay_ms,
                "retry_after_ms": self.retry_after_ms,
                "circuit_breaker_impact": self.circuit_breaker_impact,
                "partial_state_possible": self.partial_state_possible,
                "rollback_performed": self.rollback_performed,
                "debug_context": self.debug_context,
                "original_error": self.original_error,
                "details": self.rendered_details(),
        });
        if let Some(classified) = &self.stale_exec_session {
            error["stale_exec_session"] = json!(classified);
        }
        json!({ "error": error })
    }
}

impl std::fmt::Display for ToolExecutionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ToolExecutionError {}

// Use static string slices to avoid allocations for recovery suggestions.
// Delegates to the shared `ErrorCategory` recovery suggestions where possible.
/// Derives retryability, recoverability, and recovery suggestions from the
/// category.
#[inline]
fn generate_recovery_info(
    tool_name: &str,
    category: ErrorCategory,
    error_type: ToolErrorType,
) -> (bool, bool, Vec<Cow<'static, str>>) {
    let is_recoverable = category.is_retryable()
        || matches!(
            error_type,
            ToolErrorType::InvalidParameters | ToolErrorType::PermissionDenied | ToolErrorType::ResourceNotFound
        );
    let retryable =
        category.is_retryable() && !crate::retry::is_non_retryable_command_timeout(category, Some(tool_name));
    (retryable, is_recoverable, category.recovery_suggestions())
}

fn parse_error_type(raw: &str) -> ToolErrorType {
    match raw {
        "InvalidParameters" => ToolErrorType::InvalidParameters,
        "ToolNotFound" => ToolErrorType::ToolNotFound,
        "PermissionDenied" => ToolErrorType::PermissionDenied,
        "ResourceNotFound" => ToolErrorType::ResourceNotFound,
        "NetworkError" => ToolErrorType::NetworkError,
        "Timeout" => ToolErrorType::Timeout,
        "ExecutionError" => ToolErrorType::ExecutionError,
        "PolicyViolation" => ToolErrorType::PolicyViolation,
        _ => ToolErrorType::ExecutionError,
    }
}

fn format_retry_delay(delay_ms: u64) -> String {
    if delay_ms >= 1_000 {
        format!("{:.1}s", delay_ms as f64 / 1_000.0)
    } else {
        format!("{delay_ms}ms")
    }
}

/// `details.reason` value shared by every stale exec-session classification.
const STALE_EXEC_SESSION_REASON: &str = "stale_exec_session";

/// Applies the shared stale-session classification to `error`.
///
/// `input_delivered` separates a session lost after `write_stdin` wrote its
/// input, where side effects may already exist, from a lookup that failed
/// before anything was delivered.
fn classify_stale_exec_session(
    mut error: ToolExecutionError,
    session_id: &str,
    input_delivered: bool,
) -> ToolExecutionError {
    error.category = ErrorCategory::ResourceNotFound;
    error.error_type = ToolErrorType::ResourceNotFound;
    error.retryable = false;
    error.is_recoverable = true;
    error.recovery_suggestions = vec![Cow::Borrowed(
        "Start a new exec_command and use the new active session ID",
    )];
    error.retry_delay_ms = None;
    error.retry_after_ms = None;
    error.circuit_breaker_impact = false;
    error.partial_state_possible = input_delivered;
    error.rollback_performed = false;
    // Record the typed classification only. The client-facing `details`
    // payload is rendered from it when the error is serialized, so policy
    // never depends on the wire representation.
    error.stale_exec_session = Some(StaleExecSession {
        session_id: session_id.to_string(),
        input_delivered,
    });
    error
}

/// A stale `write_stdin` cause recovered from the error chain.
///
/// The precedence of the causes is significant: a failure after the input was
/// delivered must be classified with partial state possible before the
/// closed-writer and missing-session causes are considered.
struct StaleWriteStdinCause<'a> {
    session_id: &'a str,
    input_delivered: bool,
    outcome: &'static str,
    message: &'static str,
}

/// Recovers the stale `write_stdin` cause `source` carries, if any.
fn stale_write_stdin_cause(source: &Error) -> Option<StaleWriteStdinCause<'_>> {
    if let Some(lost) = source.downcast_ref::<crate::tools::exec_session::ExecSessionLostAfterInput>() {
        return Some(StaleWriteStdinCause {
            session_id: &lost.session_id,
            input_delivered: true,
            outcome: "exec_session_lost_after_input",
            message: "Lost write_stdin session after delivering input",
        });
    }
    if let Some(closed) = source.downcast_ref::<crate::tools::exec_session::ExecSessionWriterClosed>() {
        return Some(StaleWriteStdinCause {
            session_id: &closed.session_id,
            input_delivered: false,
            outcome: "exec_session_writer_closed",
            message: "Rejected write_stdin session with a closed writer",
        });
    }
    source
        .downcast_ref::<crate::tools::exec_session::ExecSessionNotFound>()
        .map(|missing| StaleWriteStdinCause {
            session_id: &missing.session_id,
            input_delivered: false,
            outcome: "stale_exec_session_rejected",
            message: "Rejected stale write_stdin session",
        })
}

/// Returns a short, non-reversible digest for a caller-supplied session id.
///
/// `write_stdin` session identifiers come from tool arguments, so they can
/// carry credential-shaped text. A digest keeps operator correlation between
/// the request, error and recovery metric without persisting the identifier
/// itself.
fn session_id_digest(session_id: &str) -> String {
    let digest = diapason_commons::utils::calculate_sha256(session_id.as_bytes());
    digest.get(..12).map(str::to_owned).unwrap_or(digest)
}

/// Applies the typed recovery state this error cause implies for the tool.
///
/// `write_stdin` distinguishes a pre-write resolution failure (nothing was
/// delivered) from a session lost after the input was written, so callers are
/// told accurately whether partial state is possible.
fn apply_explicit_error_state(mut error: ToolExecutionError, tool_name: &str, source: &Error) -> ToolExecutionError {
    if tool_name == crate::config::constants::tools::WRITE_STDIN
        && let Some(cause) = stale_write_stdin_cause(source)
    {
        debug!(
            tool_name,
            session_id_digest = %session_id_digest(cause.session_id),
            tool_recovery_outcome = cause.outcome,
            "{}",
            cause.message
        );
        return classify_stale_exec_session(error, cause.session_id, cause.input_delivered);
    }

    if tool_name != crate::config::constants::tools::APPLY_PATCH {
        return error;
    }

    if let Some(patch_error) = source.downcast_ref::<crate::tools::editing::PatchError>() {
        match patch_error {
            crate::tools::editing::PatchError::RolledBack { .. } => {
                error = error.with_partial_state(false, true);
            }
            crate::tools::editing::PatchError::Recovery { .. } => {
                error = error.with_partial_state(true, false);
            }
            _ => {}
        }
    }

    error
}

// === Bridge conversions between ErrorCategory and ToolErrorType ===

impl From<ErrorCategory> for ToolErrorType {
    fn from(cat: ErrorCategory) -> Self {
        match cat {
            ErrorCategory::InvalidParameters => ToolErrorType::InvalidParameters,
            ErrorCategory::ToolNotFound => ToolErrorType::ToolNotFound,
            ErrorCategory::ResourceNotFound => ToolErrorType::ResourceNotFound,
            ErrorCategory::PermissionDenied => ToolErrorType::PermissionDenied,
            ErrorCategory::Network | ErrorCategory::ServiceUnavailable => ToolErrorType::NetworkError,
            ErrorCategory::Timeout => ToolErrorType::Timeout,
            ErrorCategory::PolicyViolation | ErrorCategory::PlanningPolicyViolation => ToolErrorType::PolicyViolation,
            ErrorCategory::RateLimit => ToolErrorType::NetworkError,
            ErrorCategory::CircuitOpen => ToolErrorType::ExecutionError,
            ErrorCategory::Authentication => ToolErrorType::PermissionDenied,
            ErrorCategory::SandboxFailure => ToolErrorType::PolicyViolation,
            ErrorCategory::ResourceExhausted => ToolErrorType::ExecutionError,
            ErrorCategory::Cancelled => ToolErrorType::ExecutionError,
            ErrorCategory::ExecutionError => ToolErrorType::ExecutionError,
        }
    }
}

impl From<ToolErrorType> for ErrorCategory {
    fn from(t: ToolErrorType) -> Self {
        match t {
            ToolErrorType::InvalidParameters => ErrorCategory::InvalidParameters,
            ToolErrorType::ToolNotFound => ErrorCategory::ToolNotFound,
            ToolErrorType::ResourceNotFound => ErrorCategory::ResourceNotFound,
            ToolErrorType::PermissionDenied => ErrorCategory::PermissionDenied,
            ToolErrorType::NetworkError => ErrorCategory::Network,
            ToolErrorType::Timeout => ErrorCategory::Timeout,
            ToolErrorType::PolicyViolation => ErrorCategory::PolicyViolation,
            ToolErrorType::ExecutionError => ErrorCategory::ExecutionError,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;

    fn classify(err: &Error) -> ToolErrorType {
        ToolErrorType::from(diapason_commons::classify_anyhow_error(err))
    }

    #[test]
    fn classify_error_marks_rate_limit_as_network_error() {
        let err = anyhow!("provider returned 429 Too Many Requests");
        assert!(matches!(classify(&err), ToolErrorType::NetworkError));
    }

    #[test]
    fn classify_error_marks_service_unavailable_as_network_error() {
        let err = anyhow!("503 Service Unavailable");
        assert!(matches!(classify(&err), ToolErrorType::NetworkError));
    }

    #[test]
    fn classify_error_marks_weekly_usage_limit_as_execution_error() {
        let err = anyhow!("you have reached your weekly usage limit");
        assert!(matches!(classify(&err), ToolErrorType::ExecutionError));
    }

    #[test]
    fn classify_error_marks_tool_not_found() {
        let err = anyhow!("unknown tool: ask_questions");
        assert!(matches!(classify(&err), ToolErrorType::ToolNotFound));
    }

    #[test]
    fn classify_error_marks_policy_violation_before_permission() {
        let err = anyhow!("tool permission denied by policy");
        assert!(matches!(classify(&err), ToolErrorType::PolicyViolation));
    }

    const ALL_TOOL_ERROR_TYPES: [ToolErrorType; 8] = [
        ToolErrorType::InvalidParameters,
        ToolErrorType::ToolNotFound,
        ToolErrorType::PermissionDenied,
        ToolErrorType::ResourceNotFound,
        ToolErrorType::NetworkError,
        ToolErrorType::Timeout,
        ToolErrorType::ExecutionError,
        ToolErrorType::PolicyViolation,
    ];

    #[test]
    fn error_type_wire_string_round_trips() {
        for error_type in ALL_TOOL_ERROR_TYPES {
            assert_eq!(parse_error_type(error_type.as_str()), error_type);
        }
    }

    #[test]
    fn error_type_category_round_trip_is_identity() {
        // Guarantees `with_retry_decision` never changes error_type unless the
        // decision actually recategorized the error.
        for error_type in ALL_TOOL_ERROR_TYPES {
            assert_eq!(ToolErrorType::from(ErrorCategory::from(error_type)), error_type);
        }
    }

    #[test]
    fn from_anyhow_derives_error_type_from_category() {
        let err = anyhow!("provider returned 429 Too Many Requests");
        let structured = ToolExecutionError::from_anyhow("grep_search", &err, 0, false, false, None);
        assert_eq!(structured.category, ErrorCategory::RateLimit);
        assert_eq!(structured.error_type, ToolErrorType::from(structured.category));
    }

    #[test]
    fn retryable_matches_error_category_predicate() {
        for error_type in ALL_TOOL_ERROR_TYPES {
            let category = ErrorCategory::from(error_type);
            let structured = ToolExecutionError::new("grep_search".to_string(), error_type, "boom".to_string());
            assert_eq!(structured.retryable, category.is_retryable(), "retryable mismatch for {error_type:?}");
        }
    }

    /// Check structured details survive serialization and parsing back.
    #[test]
    fn structured_details_survive_the_tool_output_round_trip() {
        let error = ToolExecutionError::new("apply_patch", ToolErrorType::InvalidParameters, "version mismatch")
            .with_details(serde_json::json!({"reason": "content_hash_mismatch"}));

        let restored = ToolExecutionError::from_tool_output(&error.to_json_value()).expect("structured tool error");

        assert_eq!(restored.details, error.details);
    }

    #[test]
    fn command_tool_timeouts_are_not_retryable() {
        let structured = ToolExecutionError::new(
            crate::config::constants::tools::CREATE_PTY_SESSION.to_string(),
            ToolErrorType::Timeout,
            "command timed out".to_string(),
        );
        assert!(!structured.retryable);
    }

    #[test]
    fn tool_call_context_marks_mutating_tools_as_partial_state_possible() {
        let error = ToolExecutionError::new(
            "write_file".to_string(),
            ToolErrorType::ExecutionError,
            "write failed".to_string(),
        )
        .with_tool_call_context(
            crate::config::constants::tools::WRITE_FILE,
            &serde_json::json!({"path": "note.txt", "content": "hello"}),
        );

        assert!(error.partial_state_possible);
        assert!(!error.rollback_performed);
    }

    #[test]
    fn stale_write_stdin_session_has_precise_non_mutating_recovery() {
        let source =
            Error::new(crate::tools::exec_session::ExecSessionNotFound { session_id: "run-stale".to_string() });

        let error = ToolExecutionError::from_anyhow(
            crate::config::constants::tools::WRITE_STDIN,
            &source,
            0,
            false,
            false,
            Some("tool_registry"),
        )
        .with_tool_call_context(
            crate::config::constants::tools::WRITE_STDIN,
            &serde_json::json!({"session_id": "run-stale", "chars": ""}),
        );

        assert_eq!(error.category, ErrorCategory::ResourceNotFound);
        assert_eq!(error.error_type, ToolErrorType::ResourceNotFound);
        assert!(!error.retryable);
        assert!(error.is_recoverable);
        assert!(!error.circuit_breaker_impact);
        assert!(!error.partial_state_possible);
        assert!(!error.rollback_performed);
        assert_eq!(error.retry_delay_ms, None);
        assert_eq!(error.retry_after_ms, None);
        let details = error
            .rendered_details()
            .expect("stale-session classification must render details");
        assert_eq!(details.get("reason").and_then(Value::as_str), Some("stale_exec_session"));
        assert_eq!(details.get("session_id").and_then(Value::as_str), Some("run-stale"));
        assert!(
            details.get("input_delivered").is_none(),
            "a pre-write missing session must not report that input was delivered"
        );
        assert!(error.details.is_none(), "the typed classification must not be stored in the client-facing field");
        let message = error.user_message();
        assert!(!message.contains("Partial changes may still exist"));
        assert!(message.contains("Start a new exec_command"));
    }

    /// Reports partial state when input was delivered before the session was lost.
    #[test]
    fn write_stdin_session_lost_after_input_reports_partial_state() {
        // Input written to the session may already have been consumed, so a
        // concurrent close after the write cannot claim "no partial state".
        let source = Error::new(crate::tools::exec_session::ExecSessionLostAfterInput::new("run-lost"));

        let error = ToolExecutionError::from_anyhow(
            crate::config::constants::tools::WRITE_STDIN,
            &source,
            1,
            false,
            false,
            None,
        )
        .with_tool_call_context(
            crate::config::constants::tools::WRITE_STDIN,
            &serde_json::json!({"session_id": "run-lost", "chars": ""}),
        );

        assert_eq!(error.category, ErrorCategory::ResourceNotFound);
        assert_eq!(error.error_type, ToolErrorType::ResourceNotFound);
        assert!(!error.retryable);
        assert!(error.is_recoverable);
        assert!(!error.circuit_breaker_impact);
        assert!(error.partial_state_possible);
        assert!(!error.rollback_performed);
        assert_eq!(error.retry_delay_ms, None);
        assert_eq!(error.retry_after_ms, None);

        let details = error.rendered_details().expect("typed session loss should render details");
        assert_eq!(details.get("reason").and_then(Value::as_str), Some("stale_exec_session"));
        assert_eq!(details.get("session_id").and_then(Value::as_str), Some("run-lost"));
        assert_eq!(details.get("input_delivered").and_then(Value::as_bool), Some(true));

        let message = error.user_message();
        assert!(message.contains("Partial changes may still exist"));
        assert!(message.contains("Start a new exec_command"));
    }

    /// Preserves the typed stale-session classification through the JSON envelope.
    #[test]
    fn stale_write_stdin_classification_survives_the_wire_round_trip() {
        // The registry returns tool failures as a JSON envelope, which the
        // retry loop parses back into a structured error. The typed
        // classification must survive that round trip, or the generic
        // mutating-tool heuristic would mark a pre-write stale continuation as
        // partial state.
        let source =
            Error::new(crate::tools::exec_session::ExecSessionNotFound { session_id: "run-stale".to_string() });
        let error = ToolExecutionError::from_anyhow(
            crate::config::constants::tools::WRITE_STDIN,
            &source,
            0,
            false,
            false,
            Some("tool_registry"),
        );

        let payload = error.to_json_value();
        let round_tripped = ToolExecutionError::from_tool_output(&payload)
            .expect("the canonical envelope must parse back into a structured error")
            .with_tool_call_context(
                crate::config::constants::tools::WRITE_STDIN,
                &serde_json::json!({"session_id": "run-stale", "chars": "input"}),
            );

        assert_eq!(round_tripped.stale_exec_session, error.stale_exec_session);
        assert!(!round_tripped.partial_state_possible);
        let details = round_tripped
            .rendered_details()
            .expect("the round-tripped classification must render details");
        assert_eq!(details.get("reason").and_then(Value::as_str), Some("stale_exec_session"));
        assert!(details.get("input_delivered").is_none());

        // The envelope is a stable structured output: adapters parse the typed
        // classification back out, so its field set and values must not drift
        // silently.
        insta::assert_json_snapshot!(payload, @r###"
        {
          "error": {
            "tool_name": "write_stdin",
            "error_type": "ResourceNotFound",
            "category": "ResourceNotFound",
            "message": "exec session 'run-stale' not found",
            "retryable": false,
            "is_recoverable": true,
            "recovery_suggestions": [
              "Start a new exec_command and use the new active session ID"
            ],
            "retry_delay_ms": null,
            "retry_after_ms": null,
            "circuit_breaker_impact": false,
            "partial_state_possible": false,
            "rollback_performed": false,
            "debug_context": {
              "surface": "tool_registry",
              "attempt": null,
              "invocation_id": null,
              "metadata": []
            },
            "original_error": "exec session 'run-stale' not found",
            "details": {
              "reason": "stale_exec_session",
              "session_id": "run-stale",
              "next_action": "Start a new exec_command and use the returned session ID."
            },
            "stale_exec_session": {
              "session_id": "run-stale",
              "input_delivered": false
            }
          }
        }
        "###);
    }

    /// Leaves an `apply_patch` rejection marked as rolled back.
    #[test]
    fn tool_call_context_marks_apply_patch_failures_as_rolled_back() {
        let source = Error::new(crate::tools::editing::PatchError::RolledBack {
            original: Box::new(crate::tools::editing::PatchError::SegmentNotFound {
                path: "src/lib.rs".to_string(),
                snippet: "fn main()".to_string(),
            }),
        });
        let error = ToolExecutionError::from_anyhow(
            crate::config::constants::tools::APPLY_PATCH,
            &source,
            0,
            false,
            false,
            None,
        );

        assert!(!error.partial_state_possible);
        assert!(error.rollback_performed);
    }

    /// A credential-shaped caller-supplied session id never reaches the log.
    #[test]
    fn caller_supplied_session_ids_are_logged_as_bounded_digests() {
        let credential_shaped = "sk-live-0123456789abcdef";
        let digest = session_id_digest(credential_shaped);

        assert_eq!(digest.len(), 12, "the log field must stay bounded");
        assert!(
            digest.chars().all(|character| character.is_ascii_hexdigit()),
            "the digest must be hex rather than carry identifier text"
        );
        assert!(!digest.contains("sk-live"), "the digest must not expose the identifier");
        assert_eq!(
            digest,
            session_id_digest(credential_shaped),
            "the digest must stay stable so operators can correlate the request"
        );
        assert_ne!(digest, session_id_digest("another-session-id"));
    }

    #[test]
    fn user_message_includes_retry_summary_and_wait() {
        let mut error = ToolExecutionError::new(
            crate::config::constants::tools::READ_FILE.to_string(),
            ToolErrorType::ExecutionError,
            "read failed".to_string(),
        )
        .with_attempt(2);
        error.retry_delay_ms = Some(1_500);

        let message = error.user_message();

        assert!(message.contains("Retried 1 time before failing."));
        assert!(message.contains("Recommended wait: 1.5s."));
    }
}
