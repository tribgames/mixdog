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
async fn a_search_that_found_nothing_is_marked_no_match() {
    let rig = rig();
    let text = body(rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "grep x f"})).await);
    // The guard adds no pointer to the grep tool: this session offers no tool information, so nothing is proven covered.
    assert_eq!(text, "[exit code: 1]\n[outcome: no-match]\n\n(no output)");
}

#[tokio::test]
async fn repeated_output_is_compacted_and_the_full_capture_is_archived() {
    let rig = rig();
    let text = body(rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "repeat"})).await);
    assert!(text.starts_with("[exit code: 0]\n\ntick\n... [previous line repeated 199 more times]\n\n\n[lossless compact: consecutive-duplicates; full captured output preserved]\n[full stdout: "), "{text}");
    assert!(text.ends_with(" (1000 bytes) — use read to recover]"), "{text}");
    let archived = std::fs::read_dir(rig.dir.path().join("data/tool-results/t")).unwrap().next().unwrap().unwrap();
    assert_eq!(std::fs::read_to_string(archived.path()).unwrap(), "tick\n".repeat(200));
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
async fn promotion_arms_the_background_limit_without_setting_a_foreground_deadline() {
    let rig = rig();
    let shell = ShellTool::with_background(rig.runtime.clone(), true);
    let env = |key: &str| (key == "MIXDOG_SHELL_BACKGROUND_MAX_MS").then(|| "5000".to_owned());
    let out = shell.run(&ctx(&rig, "promo"), serde_json::json!({"command": "node fixture.js", "background": true}), false, &env).await;
    assert!(body(out).contains("task_id: task-promo"));
    assert_eq!(*rig.processes.spawn_limits.lock().unwrap(), [None]);
    let limits = rig.processes.promotion_limits.lock().unwrap();
    assert!(matches!(&limits[..], [(handle, limit)] if handle.0 == "task-promo" && !limit.is_zero() && limit.as_millis() <= 5000));
}

#[tokio::test]
async fn a_foreground_only_shell_rejects_background_options_before_starting() {
    let rig = rig();
    let shell = ShellTool::with_background(rig.runtime.clone(), false);
    for (field, value) in [("background", serde_json::json!(true)), ("wait_ms", serde_json::json!(1000))] {
        let mut args = serde_json::json!({"command": "echo hi"});
        args[field] = value;
        let error = shell.call(&ctx(&rig, "foreground"), args).await.unwrap_err();
        assert!(matches!(error.code, ToolErrorCode::InvalidArgs { field: actual, .. } if actual == field));
        assert!(shell.spec().input_schema["properties"].get(field).is_none());
    }
    assert!(rig.processes.seen.lock().unwrap().is_empty());
}

/// Every job that goes to the background names itself to the task-report chain, started there or moved there at the end of
/// its hold, with what its card shows beside the text: the command and when it went there. A command that ended within its
/// call names nothing.
#[tokio::test(start_paused = true)]
async fn every_backgrounded_job_and_no_foreground_run_carries_the_report_meta() {
    let rig = rig();
    let begun = tokio::time::Instant::now();
    let mut config = rig.runtime.config.clone_for_test();
    config.now_ms = Arc::new(move || golden_ms() + begun.elapsed().as_secs() * 1000);
    let shell = ShellTool::new(ExecRuntime::new(config));
    let started = shell.call(&ctx(&rig, "b1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    assert_eq!(
        started.meta,
        Some(serde_json::json!({"code": "shell-report", "executionId": "task-b1", "card": {"label": "sleep 100", "started": "2026-01-02T03:04:05.678Z"}}))
    );
    let promoted = shell.call(&ctx(&rig, "p1"), serde_json::json!({"command": "run-limited", "timeout_ms": 4000, "wait_ms": 1000})).await.unwrap();
    assert_eq!(
        promoted.meta,
        Some(serde_json::json!({"code": "shell-report", "executionId": "task-p1", "card": {"label": "run-limited", "started": "2026-01-02T03:04:06.678Z"}}))
    );
    let foreground = shell.call(&ctx(&rig, "f1"), serde_json::json!({"command": "echo hi"})).await.unwrap();
    assert_eq!(foreground.meta.as_ref().and_then(|meta| meta.get("code")), None, "{:?}", foreground.meta);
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
    assert!(read.ends_with("\n\n(no new output)"), "{read}");
}

/// A command moved to the background is work its owner waits on until it ends; another owner's, and an ended one, are not.
#[tokio::test]
async fn a_background_command_is_work_its_owner_waits_on_until_it_ends() {
    let rig = rig();
    let owner = ThreadId::from("t");
    assert!(!rig.runtime.has_active(&owner, false), "nothing is running yet");
    rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    assert!(rig.runtime.has_active(&owner, true));
    assert!(rig.runtime.has_active(&owner, false));
    assert!(!rig.runtime.has_active(&ThreadId::from("other"), false));
    assert_eq!(rig.runtime.active(&owner, true), [("task-c1".to_owned(), "sleep 100".to_owned())], "named by its id and what it runs");
    assert!(rig.runtime.active(&ThreadId::from("other"), true).is_empty());
    rig.task.call(&ctx(&rig, "c2"), serde_json::json!({"action": "cancel", "task_id": "task-c1"})).await.unwrap();
    assert!(!rig.runtime.has_active(&owner, false), "an ended task is not work");
    assert!(rig.runtime.active(&owner, false).is_empty());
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

/// The blocking `task wait` is gone: a call with it, through the argument guard or straight to the handler, is refused with
/// what to do instead, and the task it named keeps running.
#[tokio::test]
async fn task_wait_is_refused_and_names_its_replacement() {
    let rig = rig();
    rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let c = ctx(&rig, "c2");
    let removed = "Error: task action \"wait\" was removed. Completions and check-ins arrive automatically as a task notification that starts your next turn: say what is still running and end the turn instead of waiting.";
    for args in
        [serde_json::json!({"action": "wait", "task_id": "task-c1"}), serde_json::json!({"action": " Wait ", "task_id": "task-c1", "timeout_ms": 3_600_000})]
    {
        assert_eq!(body(rig.task.call(&c, args).await), removed);
    }
    assert_eq!(body(rig.task.execute(&c, serde_json::json!({"action": "wait", "task_id": "task-c1"})).await), removed);
    assert_eq!(rig.runtime.config.wake.active_waits(&ThreadId::from("t")), 0, "nothing waits");
    assert_eq!(rig.runtime.get(&ThreadId::from("t"), "task-c1").unwrap().status(), JobStatus::Running);
}

#[tokio::test]
async fn cwd_must_be_an_existing_directory() {
    let rig = rig();
    let err = rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "echo x", "cwd": "missing-dir"})).await.unwrap_err();
    assert!(matches!(err.code, ToolErrorCode::NotFound { .. }));
    assert!(err.message_for_model.starts_with("Error: [shell-tool-failed] shell cwd \""));
    assert!(err.message_for_model.ends_with("missing-dir\" does not exist"));
}

/// Node resolves the `cwd` argument (`resolve(sessionCwd, cwd)`), so `.` and `..` fold: the folder the
/// command runs in, the one a job is recorded under and the one the error names are one spelling.
#[tokio::test]
async fn cwd_is_folded_like_a_resolved_path() {
    let rig = rig();
    let err = rig.shell.call(&ctx(&rig, "c2"), serde_json::json!({"command": "echo x", "cwd": "a/../b/./missing-dir"})).await.unwrap_err();
    let named = err.message_for_model.rsplit_once("shell cwd \"").expect("names the folder").1;
    assert!(!named.contains("..") && !named.contains("/./") && !named.contains("\\.\\"), "{named}");
    assert!(named.ends_with(&format!("b{}missing-dir\" does not exist", std::path::MAIN_SEPARATOR)), "{named}");
}
