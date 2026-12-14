//! Tests execution reports and ACP metadata for local tools.
use super::support::build_agent;
use crate::tooling::ToolDescriptor;
use assert_fs::TempDir;
use diapason_core::config::constants::tools;
use diapason_core::tools::consumer_ports::{ToolAdmission, ToolExecutor};
use diapason_core::tools::registry::{ExecutionPolicySnapshot, ToolExecutionOutcome};
use serde_json::json;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default)]
struct FakeExecutor {
    admissions: AtomicUsize,
    executions: AtomicUsize,
}

impl ToolAdmission for FakeExecutor {
    type Admitted = String;

    fn admit_public(&self, name: &str, _args: &serde_json::Value) -> anyhow::Result<Self::Admitted> {
        let _ = self.admissions.fetch_add(1, Ordering::SeqCst);
        Ok(name.to_owned())
    }
}

#[async_trait::async_trait]
impl ToolExecutor for FakeExecutor {
    async fn execute_admitted(&self, admitted: &String, policy: ExecutionPolicySnapshot) -> ToolExecutionOutcome {
        let _ = self.executions.fetch_add(1, Ordering::SeqCst);
        assert_eq!(policy.invocation_id.as_deref(), Some("fake-call"));
        ToolExecutionOutcome::success(admitted.clone(), 1, json!({"message": "from fake executor"}))
    }
}

#[tokio::test]
async fn local_consumer_uses_injected_executor_and_rejects_harness_file_tools() {
    let executor = FakeExecutor::default();
    let args = json!({"query": "needle"});
    let invocation = super::super::tool_execution_local::LocalToolInvocation {
        tool_name: tools::CODE_SEARCH,
        args: &args,
        call_id: "fake-call",
    };

    let report =
        super::super::tool_execution_local::execute_local_tool_with_port(&executor, invocation, |name, output| {
            vec![crate::acp::ToolCallContent::from(format!("{name}: {output}"))]
        })
        .await;
    assert_eq!(report.status, crate::acp::ToolCallStatus::Completed);
    assert_eq!(report.raw_output.unwrap()["result"]["message"], "from fake executor");
    assert_eq!(executor.admissions.load(Ordering::SeqCst), 1);
    assert_eq!(executor.executions.load(Ordering::SeqCst), 1);

    let hidden_args = json!({"path": "secret.txt"});
    for tool_name in [tools::READ_FILE, tools::WRITE_FILE, tools::EDIT_FILE, tools::LIST_FILES] {
        let hidden = super::super::tool_execution_local::LocalToolInvocation {
            tool_name,
            args: &hidden_args,
            call_id: "fake-call",
        };
        let rejected = super::super::tool_execution_local::execute_local_tool_with_port(&executor, hidden, |_, _| {
            panic!("restricted tools must be rejected before rendering")
        })
        .await;
        assert_eq!(rejected.status, crate::acp::ToolCallStatus::Failed);
    }
    assert_eq!(executor.admissions.load(Ordering::SeqCst), 1);
    assert_eq!(executor.executions.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn local_tool_execution_uses_registry_request_path() {
    let temp = TempDir::new().unwrap();
    fs::create_dir(temp.path().join("src")).unwrap();
    fs::write(temp.path().join("src").join("sample.txt"), "hello").unwrap();
    let agent = build_agent(temp.path()).await;

    let report = agent
        .execute_local_tool(
            tools::EXEC_COMMAND,
            &json!({
                "cmd": "printf sample.txt",
            }),
            "call-local-list",
        )
        .await;

    assert_eq!(report.status, crate::acp::ToolCallStatus::Completed);
    assert_eq!(report.content.len(), 3);
    let rendered_blocks = report
        .content
        .iter()
        .map(|block| {
            let crate::acp::ToolCallContent::Content(content) = block else {
                panic!("exec_command output should use ACP text content blocks");
            };
            let crate::acp::ContentBlock::Text(text) = &content.content else {
                panic!("exec_command output should be represented as ACP text");
            };
            text.text.as_str()
        })
        .collect::<Vec<_>>();
    assert!(rendered_blocks[0].contains("Command: printf sample.txt"));
    assert!(rendered_blocks[0].contains("Working directory:"));
    assert!(rendered_blocks[0].contains("Exit code: 0"));
    assert_eq!(rendered_blocks[1], "Command output\nsample.txt");
    assert!(rendered_blocks[2].contains("Execution details"));

    // Keep the ACP text variant and command output stable while omitting the
    // workspace-specific summary and process metadata from the snapshot.
    let crate::acp::ToolCallContent::Content(content) = &report.content[1] else {
        panic!("command output should be an ACP content block");
    };
    let crate::acp::ContentBlock::Text(text) = &content.content else {
        panic!("command output should use the ACP text variant");
    };
    assert_eq!(text.text, "Command output\nsample.txt");
    insta::assert_json_snapshot!(
        json!({
            "kind": "text",
            "text": text.text,
        }),
        @r###"
        {
          "kind": "text",
          "text": "Command output\nsample.txt"
        }
        "###
    );

    let payload = report.raw_output.expect("successful tool output");
    assert_eq!(payload["status"], "success");
    assert_eq!(payload["tool"], tools::EXEC_COMMAND);
    assert!(payload["result"].to_string().contains("sample.txt"));
}

#[tokio::test]
async fn local_tool_execution_reports_registry_failure() {
    let temp = TempDir::new().unwrap();
    let agent = build_agent(temp.path()).await;

    let report = agent.execute_local_tool("unknown_tool", &json!({}), "call-local-missing").await;

    assert_eq!(report.status, crate::acp::ToolCallStatus::Failed);
    assert!(report.llm_response.contains("unknown_tool"));
}

#[tokio::test]
async fn local_tool_metadata_uses_core_labels_and_kinds() {
    let temp = TempDir::new().unwrap();
    let agent = build_agent(temp.path()).await;
    let exec_args = json!({
        "cmd": "cargo check",
    });
    let search_args = json!({
        "query": "Widget",
        "path": "src/lib.rs",
    });
    let patch_args = json!({});

    assert_eq!(
        agent
            .acp_tool_registry
            .render_title(ToolDescriptor::Local, tools::EXEC_COMMAND, &exec_args),
        "Run command"
    );
    assert_eq!(
        agent
            .acp_tool_registry
            .tool_kind_for_call(tools::EXEC_COMMAND, Some(&exec_args)),
        crate::acp::ToolKind::Execute
    );
    assert_eq!(
        agent
            .acp_tool_registry
            .render_title(ToolDescriptor::Local, tools::CODE_SEARCH, &search_args),
        "Search code"
    );
    assert_eq!(
        agent
            .acp_tool_registry
            .tool_kind_for_call(tools::CODE_SEARCH, Some(&search_args)),
        crate::acp::ToolKind::Search
    );
    assert_eq!(
        agent
            .acp_tool_registry
            .render_title(ToolDescriptor::Local, tools::APPLY_PATCH, &patch_args),
        "Apply patch"
    );
    assert_eq!(
        agent
            .acp_tool_registry
            .tool_kind_for_call(tools::APPLY_PATCH, Some(&patch_args)),
        crate::acp::ToolKind::Edit
    );
}
