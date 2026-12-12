//! Implements workspace-local ACP file tools and converts their results for the Zed client.
mod list_files;

use super::super::types::SessionHandle;
use super::ZedAgent;
use super::read_certification::{ReadCertification, capture_read_version, certification_metrics, expected_read_hash};
use super::tool_execution::cancelable_session_request;
use crate::acp;
use crate::reports::{
    TOOL_RESPONSE_KEY_CONTENT, TOOL_RESPONSE_KEY_CONTENT_HASH, TOOL_RESPONSE_KEY_PATH, TOOL_RESPONSE_KEY_STATUS,
    TOOL_RESPONSE_KEY_TOOL, TOOL_RESPONSE_KEY_TRUNCATED, TOOL_SUCCESS_LABEL, ToolExecutionReport, create_diff_content,
};
use crate::tooling::{TOOL_READ_FILE_LIMIT_ARG, TOOL_READ_FILE_LINE_ARG};
use crate::zed::connection::ConnectionHandle;
use anyhow::Result;
use diapason_core::config::constants::tools;
use diapason_core::llm::provider::MessageRole;
use diapason_core::tools::consumer_ports::ToolExecutor;
use diapason_core::tools::registry::{ExecutionPolicySnapshot, ToolExecutionOutcome};
use diapason_core::utils::ansi_parser::strip_ansi;
use serde_json::{Value, json};
use tracing::warn;

const RESTRICTED_LOCAL_TOOLS: &[&str] = &["debug_agent", "analyze_agent", "execute_code"];
const HARNESS_FILE_TOOLS: &[&str] = &[tools::READ_FILE, tools::WRITE_FILE, tools::EDIT_FILE, tools::LIST_FILES];

/// Arguments shared by local-tool dispatch paths.
#[derive(Clone, Copy)]
pub(super) struct LocalToolInvocation<'a> {
    pub(super) tool_name: &'a str,
    pub(super) args: &'a Value,
    pub(super) call_id: &'a str,
}

pub(super) struct SessionLocalToolRequest<'a> {
    pub(super) session: &'a SessionHandle,
    /// Executor already scoped to this session's own subagent controller.
    ///
    /// The caller must pass the port it resolved for the call rather than
    /// letting execution re-derive one, or a prompt-driven `agent` call would
    /// run through the workspace's ownerless controller and escape session
    /// ownership.
    pub(super) port: &'a dyn LocalExecutor,
    pub(super) invocation: LocalToolInvocation<'a>,
}

pub(super) struct ClientFileReadRequest<'a> {
    pub(super) session: &'a SessionHandle,
    pub(super) client: &'a ConnectionHandle,
    pub(super) session_id: &'a acp::SessionId,
    pub(super) args: &'a Value,
}

/// Keep the admitted value inside the session executor. ACP only needs
/// the terminal outcome, regardless of the concrete admission evidence.
#[async_trait::async_trait]
pub(super) trait LocalExecutor: Send + Sync {
    async fn execute_local(&self, invocation: LocalToolInvocation<'_>) -> Result<ToolExecutionOutcome>;
}

#[async_trait::async_trait]
impl<T: ToolExecutor> LocalExecutor for T {
    async fn execute_local(&self, invocation: LocalToolInvocation<'_>) -> Result<ToolExecutionOutcome> {
        let prepared = self.admit_public(invocation.tool_name, invocation.args)?;
        let policy = ExecutionPolicySnapshot::default().with_invocation_id(Some(invocation.call_id.to_string()));
        Ok(self.execute_admitted(&prepared, policy).await)
    }
}

fn authorize_local_tool(tool_name: &str) -> std::result::Result<(), ToolExecutionReport> {
    if RESTRICTED_LOCAL_TOOLS.contains(&tool_name) || HARNESS_FILE_TOOLS.contains(&tool_name) {
        warn!(tool = tool_name, "Attempted execution of restricted tool from external ACP client");
        return Err(ToolExecutionReport::failure(
            tool_name,
            &format!("Tool '{tool_name}' is not available to external clients"),
        ));
    }
    Ok(())
}

/// Execute the ACP local consumer contract without constructing a registry or agent.
pub(in crate::zed::agent) async fn execute_local_tool_with_port<F>(
    port: &dyn LocalExecutor,
    invocation: LocalToolInvocation<'_>,
    render: F,
) -> ToolExecutionReport
where
    F: Fn(&str, &Value) -> Vec<acp::ToolCallContent>,
{
    if let Err(rejection) = authorize_local_tool(invocation.tool_name) {
        return rejection;
    }
    let outcome = match port.execute_local(invocation).await {
        Ok(outcome) => outcome,
        Err(error) => return ToolExecutionReport::failure(invocation.tool_name, &error.to_string()),
    };
    match outcome.result {
        Ok(output) => {
            let content = render(invocation.tool_name, &output);
            let payload = json!({
                TOOL_RESPONSE_KEY_STATUS: TOOL_SUCCESS_LABEL,
                TOOL_RESPONSE_KEY_TOOL: invocation.tool_name,
                "result": output.clone(),
            });
            ToolExecutionReport::success(content, Vec::new(), payload)
        }
        Err(error) => {
            let message = error.user_message();
            warn!(
                error = %message,
                tool = invocation.tool_name,
                attempts = outcome.attempts,
                "Failed to execute local tool"
            );
            ToolExecutionReport::structured_failure(&error)
        }
    }
}

impl ZedAgent {
    pub(super) async fn execute_local_tool(&self, tool_name: &str, args: &Value, call_id: &str) -> ToolExecutionReport {
        let invocation = LocalToolInvocation { tool_name, args, call_id };
        self.execute_local_tool_with_port(&self.local_tool_registry, invocation).await
    }

    pub(super) async fn execute_session_local_tool(
        &self,
        request: SessionLocalToolRequest<'_>,
    ) -> ToolExecutionReport {
        self.execute_session_local_invocation(request.session, request.port, request.invocation)
            .await
    }

    async fn execute_session_local_invocation(
        &self,
        session: &SessionHandle,
        port: &dyn LocalExecutor,
        invocation: LocalToolInvocation<'_>,
    ) -> ToolExecutionReport {
        let execution = Box::pin(self.execute_local_tool_with_port(port, invocation));
        if !diapason_core::subagents::is_subagent_tool(invocation.tool_name) {
            return execution.await;
        }

        let parent_session_id = match session.data.lock() {
            Ok(data) => data.session_id.to_string(),
            Err(error) => {
                return ToolExecutionReport::failure(
                    invocation.tool_name,
                    &format!("Failed to read ACP session identifier for subagent invocation: {error}"),
                );
            }
        };
        let parent_messages = match self.resolved_messages(session) {
            Ok(messages) => messages,
            Err(error) => {
                return ToolExecutionReport::failure(
                    invocation.tool_name,
                    &format!("Failed to read ACP session messages for subagent invocation: {error:#}"),
                );
            }
        };
        let current_input = parent_messages
            .iter()
            .rev()
            .find(|message| message.role == MessageRole::User)
            .map(|message| message.content.as_text().into_owned())
            .unwrap_or_default();
        let context =
            diapason_core::subagents::SubagentInvocationContext::new(parent_session_id, parent_messages, current_input);
        diapason_core::subagents::with_subagent_invocation_context(context, execution).await
    }

    /// Admit and execute one public tool call, mapping the outcome into an ACP report.
    pub(in crate::zed::agent) async fn execute_local_tool_with_port(
        &self,
        port: &dyn LocalExecutor,
        invocation: LocalToolInvocation<'_>,
    ) -> ToolExecutionReport {
        execute_local_tool_with_port(port, invocation, |name, output| self.render_local_tool_content(name, output))
            .await
    }

    fn render_local_tool_content(&self, tool_name: &str, output: &Value) -> Vec<acp::ToolCallContent> {
        match tool_name {
            tools::EXEC_COMMAND | tools::RUN_PTY_CMD | tools::WRITE_STDIN => self.render_exec_command_content(output),
            tools::EDIT_FILE | tools::WRITE_FILE | tools::CREATE_FILE => Self::render_file_edit_content(output)
                .unwrap_or_else(|| self.render_text_tool_content(tool_name, output)),
            _ => self.render_text_tool_content(tool_name, output),
        }
    }

    fn render_file_edit_content(output: &Value) -> Option<Vec<acp::ToolCallContent>> {
        let path = output.get("path").and_then(Value::as_str)?;
        let new_text = output.get("new_text").and_then(Value::as_str)?;
        let old_text = output.get("old_text").and_then(Value::as_str);
        Some(vec![create_diff_content(path, old_text, new_text)])
    }

    fn render_text_tool_content(&self, tool_name: &str, output: &Value) -> Vec<acp::ToolCallContent> {
        let mut sections = self.render_stream_output_sections(output);
        if sections.is_empty() {
            sections = self.render_fallback_output_sections(output);
        }
        if sections.is_empty() {
            sections.push(format!("{tool_name} completed without output"));
        }

        vec![acp::ToolCallContent::from(sections.join("\n"))]
    }

    fn render_stream_output_sections(&self, output: &Value) -> Vec<String> {
        let mut sections = Vec::with_capacity(10);

        for (field, truncated_label) in [("stdout", "[stdout truncated]"), ("stderr", "[stderr truncated]")] {
            if let Some(value) = output.get(field).and_then(Value::as_str).filter(|value| !value.is_empty()) {
                let (rendered, truncated) = self.render_plain_text(value);
                sections.push(format!("{field}:\n{rendered}"));
                if truncated {
                    sections.push(truncated_label.to_string());
                }
            }
        }

        sections
    }

    fn render_fallback_output_sections(&self, output: &Value) -> Vec<String> {
        let (plain, truncated_label) =
            if let Some(message) = output.get("message").and_then(Value::as_str).filter(|value| !value.is_empty()) {
                (strip_ansi(message), "[message truncated]")
            } else {
                let summary = serde_json::to_string_pretty(output).unwrap_or_else(|_| output.to_string());
                (strip_ansi(&summary), "[response truncated]")
            };
        let (rendered, truncated) = self.truncate_text(&plain);
        let mut sections = vec![rendered];
        if truncated {
            sections.push(truncated_label.to_string());
        }
        sections
    }

    fn render_plain_text(&self, output: &str) -> (String, bool) {
        let plain = strip_ansi(output);
        self.truncate_text(&plain)
    }

    /// Read a file through the ACP client and certify the version for stable bytes.
    pub(super) async fn run_read_file(
        &self,
        request: ClientFileReadRequest<'_>,
    ) -> Result<ToolExecutionReport, String> {
        let path = self.parse_tool_path(request.session, request.args)?;
        let line = Self::parse_positive_argument(request.args, TOOL_READ_FILE_LINE_ARG)?;
        let limit = Self::parse_positive_argument(request.args, TOOL_READ_FILE_LIMIT_ARG)?;

        let acp_request = acp::ReadTextFileRequest::new(request.session_id.clone(), path.clone())
            .line(line)
            .limit(limit);

        let response =
            match cancelable_session_request(&request.session.cancellation, request.client.read_text_file(acp_request))
                .await
            {
                Some(Ok(response)) => response,
                Some(Err(error)) => {
                    warn!(%error, path = ?path, "Failed to read file via ACP client");
                    return Err(format!("Unable to read file: {error}"));
                }
                None => return Ok(ToolExecutionReport::cancelled(tools::READ_FILE)),
            };

        let plain_response = strip_ansi(&response.content);
        let (truncated_content, truncated) = self.truncate_text(&plain_response);
        let mut tool_content = truncated_content.clone();
        if truncated {
            tool_content.push_str("\n\n[truncated]");
        }

        // A certified version asserts that the returned window came from the
        // current on-disk bytes; it does not assert that the model saw the whole
        // file. See `read_certification` for the projection rule and the
        // outcome categories withheld versions are counted under.
        let certification = ReadCertification::new(certification_metrics(self, request.session));
        let expected_hash = expected_read_hash(&path, line, limit, &truncated_content, truncated, &certification).await;

        let content_hash = match expected_hash {
            None => Value::Null,
            Some(expected_hash) => {
                capture_read_version(self, request.session, &path, &expected_hash, &certification).await
            }
        };

        let payload = json!({
            TOOL_RESPONSE_KEY_STATUS: TOOL_SUCCESS_LABEL,
            TOOL_RESPONSE_KEY_TOOL: tools::READ_FILE,
            TOOL_RESPONSE_KEY_PATH: path.to_string_lossy(),
            TOOL_RESPONSE_KEY_CONTENT: truncated_content,
            TOOL_RESPONSE_KEY_CONTENT_HASH: content_hash,
            TOOL_RESPONSE_KEY_TRUNCATED: truncated,
        });

        let locations = vec![acp::ToolCallLocation::new(path.clone()).line(line)];

        Ok(ToolExecutionReport::success(vec![acp::ToolCallContent::from(tool_content)], locations, payload))
    }

    pub(crate) async fn run_list_files(&self, args: &Value) -> Result<ToolExecutionReport, String> {
        self.run_list_files_inner(args).await
    }

    pub(super) async fn run_session_list_files(
        &self,
        session: &SessionHandle,
        args: &Value,
    ) -> Result<ToolExecutionReport, String> {
        self.run_session_list_files_inner(session, args).await
    }
}

#[cfg(test)]
mod consumer_port_tests {
    use diapason_core::tools::consumer_ports::ToolAdmission;
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct FakeGateway {
        admissions: AtomicUsize,
        executions: AtomicUsize,
    }

    struct FakeAdmitted {
        name: String,
        args: Value,
    }

    impl ToolAdmission for FakeGateway {
        type Admitted = FakeAdmitted;

        fn admit_public(&self, name: &str, args: &Value) -> Result<Self::Admitted> {
            let _ = self.admissions.fetch_add(1, Ordering::SeqCst);
            anyhow::ensure!(name == tools::EXEC_COMMAND, "tool unavailable");
            Ok(FakeAdmitted { name: name.to_string(), args: args.clone() })
        }
    }

    #[async_trait::async_trait]
    impl ToolExecutor for FakeGateway {
        async fn execute_admitted(
            &self,
            admitted: &FakeAdmitted,
            policy: ExecutionPolicySnapshot,
        ) -> ToolExecutionOutcome {
            let _ = self.executions.fetch_add(1, Ordering::SeqCst);
            assert_eq!(policy.invocation_id.as_deref(), Some("call-1"));
            assert_eq!(admitted.args["cmd"], "exit 1");
            ToolExecutionOutcome::success(admitted.name.clone(), 1, json!({"exit_code": 1}))
        }
    }

    #[tokio::test]
    async fn acp_admits_before_execution_and_preserves_process_outcome() {
        let gateway = FakeGateway::default();
        let args = json!({"cmd": "exit 1"});
        let invocation = LocalToolInvocation {
            tool_name: tools::EXEC_COMMAND,
            args: &args,
            call_id: "call-1",
        };
        let outcome = gateway.execute_local(invocation).await.expect("admitted call");
        assert_eq!(outcome.result.expect("transport success")["exit_code"], 1);
        assert_eq!(gateway.admissions.load(Ordering::SeqCst), 1);
        assert_eq!(gateway.executions.load(Ordering::SeqCst), 1);

        let rejected = LocalToolInvocation {
            tool_name: "missing",
            args: &args,
            call_id: "call-1",
        };
        assert!(gateway.execute_local(rejected).await.is_err());
        assert_eq!(gateway.executions.load(Ordering::SeqCst), 1);
    }
}
