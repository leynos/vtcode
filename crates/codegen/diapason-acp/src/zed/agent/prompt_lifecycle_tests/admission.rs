//! Order cancellation and a hook refusal over a real duplex ACP connection.
use super::*;
use diapason_core::config::{HookCommandConfig, HookGroupConfig};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::unix::pipe::OpenOptions;

#[rstest::rstest]
#[case::refused(false, StopReason::Refusal)]
#[case::cancelled(true, StopReason::Cancelled)]
#[tokio::test]
async fn admission_hook_refusal(#[case] cancel: bool, #[case] expected: StopReason) {
    let mut harness = lifecycle_harness(vec![ScriptedStep::Answer("unexpected")], false).await;
    let agent = Arc::get_mut(&mut harness.agent).expect("unshared agent");
    let config = agent.vt_config.get_or_insert_with(Default::default);
    config.hooks.lifecycle.user_prompt_submit = vec![HookGroupConfig {
        matcher: None,
        hooks: vec![HookCommandConfig {
            command: "printf 1 > entered && read -r release < proceed && printf refused >&2 && exit 2".to_owned(),
            ..Default::default()
        }],
    }];
    let agent = Arc::clone(&harness.agent);
    let notifications = run_client(&harness, async move |cx, workspace, _| {
        let entered = workspace.join("entered");
        let proceed = workspace.join("proceed");
        assert!(
            std::process::Command::new("mkfifo")
                .args([&entered, &proceed])
                .status()
                .expect("create prompt hook gates")
                .success()
        );
        let pipes = OpenOptions::new();
        let mut started = pipes.open_receiver(&entered).expect("observe prompt hook");
        let _keep_open = pipes.open_sender(&entered).expect("prevent premature EOF");
        let _reader = pipes.open_receiver(&proceed).expect("open release gate");
        let mut release = pipes.open_sender(&proceed).expect("control release gate");
        let session_id = initialize_and_create_session(&cx, workspace).await?;
        let mut prompt = Box::pin(cx.send_request(prompt_request(&session_id, "blocked")).block_task());
        assert!(poll_once(prompt.as_mut()).await.is_pending());
        assert_eq!(started.read_u8().await.expect("hook entered"), b'1');
        if cancel {
            cx.send_notification(CancelNotification::new(session_id.clone()))?;
            wait_for_cancellation(&agent, &session_id).await;
        }
        release.write_all(b"refuse\n").await.expect("release hook");
        assert_eq!(prompt.await?.stop_reason, expected);
        Ok(())
    })
    .await;
    assert!(assistant_messages(&notifications).is_empty());
    assert!(harness.provider.requests().is_empty());
}
