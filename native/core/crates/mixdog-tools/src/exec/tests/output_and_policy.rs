//! Output decoding and compaction, the exec policy, background options and the working directory.

use super::*;

/// Legacy programs write in the OEM code page; on a CP949 host the bytes are decoded, not garbled.
#[tokio::test]
async fn cp949_output_is_decoded_with_the_oem_page() {
    let rig = rig();
    let mut config = rig.runtime.config.clone_for_test();
    config.oem = Some("euc-kr");
    let shell = ShellTool::new(ExecRuntime::new(config));
    let text = body(shell.call(&ctx(&rig, "k1"), serde_json::json!({"command": "korean"})).await);
    assert_eq!(text, "[exit code: 0]\n\n한글 출력\n");
    // The default host decodes UTF-8 (the invalid bytes become U+FFFD).
    let text = body(rig.shell.call(&ctx(&rig, "k2"), serde_json::json!({"command": "korean"})).await);
    assert!(text.contains('\u{FFFD}'), "{text}");
}

#[tokio::test]
async fn a_destructive_command_gets_its_warning_after_the_status_line() {
    let rig = rig();
    let text = body(rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "echo hi; git reset --hard"})).await);
    assert_eq!(text, "[exit code: 0]\n⚠️ may discard uncommitted changes\n\nhi; git reset --hard\n");
}

#[tokio::test]
async fn the_exec_policy_refuses_before_anything_is_spawned() {
    let rig = rig();
    let err = rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "shutdown now"})).await.unwrap_err();
    assert_eq!(
        err.message_for_model,
        "Error: [shell-tool-failed] command blocked by exec policy — destructive or system-destabilising pattern (hard block) [rule hard-block]"
    );
    assert!(rig.processes.senders.lock().unwrap().is_empty());
}

#[tokio::test]
async fn held_command_moves_to_background_and_task_cancels_it() {
    let rig = rig();
    let text = body(rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "sleep 100", "background": true})).await);
    assert!(text.ends_with("\nstarted in the background"), "{text}");
    assert!(!text.contains("since you last saw it"), "{text}");
    let c = ctx(&rig, "c2");
    let cancelled = body(rig.task.call(&c, serde_json::json!({"action": "cancel", "task_id": "task-c1"})).await);
    assert_eq!(cancelled, "status: completed\ntask_id: task-c1\ncancelled: shell/shell");
    let read = body(rig.task.call(&c, serde_json::json!({"action": "read", "task_id": "task-c1"})).await);
    assert!(read.contains("status: cancelled\nexit_code: 137\n"), "{read}");
    assert!(read.ends_with("\n\n(no output)"), "{read}");
}

/// A command moved to the background is its owner's work until it ends, and waited on only when awaited; another owner's, and an
/// ended one, are neither.
#[tokio::test]
async fn a_background_command_is_its_owners_work_until_it_ends() {
    let rig = rig();
    let owner = ThreadId::from("t");
    assert!(!rig.runtime.has_active(&owner, false), "nothing is running yet");
    rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    assert!(!rig.runtime.has_active(&owner, true), "its model does not wait for it");
    assert!(rig.runtime.has_active(&owner, false));
    assert!(!rig.runtime.has_active(&ThreadId::from("other"), false));
    assert_eq!(rig.runtime.active(&owner), [("task-c1".to_owned(), "sleep 100".to_owned(), 0)], "named by its id and what it runs");
    assert!(rig.runtime.active(&ThreadId::from("other")).is_empty());
    rig.task.call(&ctx(&rig, "c2"), serde_json::json!({"action": "cancel", "task_id": "task-c1"})).await.unwrap();
    assert!(!rig.runtime.has_active(&owner, false), "an ended task is not work");
    assert!(rig.runtime.active(&owner).is_empty());
}

/// A hook that declines (`false`) falls through to the owner, as Node's `enqueueFallback` does; a
/// call without a hook goes straight to the owner.
#[tokio::test(start_paused = true)]
async fn a_declined_or_missing_hook_falls_back_to_the_owner() {
    let owner = Arc::new(OwnerNotices::default());
    let declined = ToolNotify(Arc::new(|_: &str, _: &JsonValue| false));
    background_end(Some(declined), &owner).await;
    background_end(None, &owner).await;
    assert_eq!(*owner.0.lock().unwrap(), vec![("t".to_owned(), "shell/task-c1/cancelled".to_owned()); 2]);
}

#[tokio::test]
async fn cwd_must_be_an_existing_directory() {
    let rig = rig();
    let err = rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "echo x", "cwd": "missing-dir"})).await.unwrap_err();
    assert!(matches!(err.code, ToolErrorCode::NotFound { .. }));
    assert!(err.message_for_model.starts_with("Error: [shell-tool-failed] shell cwd \""));
    assert!(err.message_for_model.ends_with("missing-dir\" does not exist"));
}
