//! Turn review: sealed checkpoints, the changes a turn's end carries, and coded notices.

use super::*;

use super::super::testing::awaiting;

/// Every `turndone` independently seals and fixes its own checkpoint: a completion wake opens a
/// fresh turn review under its own distinct `checkpointId`, leaving the prior turn's sealed
/// change record intact while recording only subsequent changes under the wake's checkpoint.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup: a git workspace and file edits")]
async fn a_completion_wake_seals_its_own_distinct_checkpoint_without_mutating_prior_turn() {
    use mixdog_core_api::turn_review::{CallChange, ChangesRead, ReviewContent, TurnReviewApi};
    use mixdog_tools::exec::TaskNotifier;
    let rig = Rig::new();
    let ws = tempfile::tempdir().unwrap();
    let root = ws.path().canonicalize().unwrap().to_string_lossy().trim_start_matches(r"\\?\").to_owned();
    crate::session::worktree::worktree_tests::copy_empty_repo(std::path::Path::new(&root));
    std::fs::write(ws.path().join("a.txt"), "one\n").unwrap();
    let cwd = root.clone();
    let mut deps = rig.deps_parts(rig.store.clone());
    let review = Arc::new(SealWatch { inner: deps.turn_review.clone(), sealed: tokio::sync::Notify::new() });
    deps.turn_review = review.clone();
    let deps = Arc::new(deps);
    let tool = review.clone();
    let turn_index = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    rig.set_script(Arc::new(move |run| {
        let (cwd, tool, turn_index) = (cwd.clone(), tool.clone(), turn_index.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.review.start(&cwd);
            assert!(run.review.ready().await.is_some(), "a review");
            let idx = turn_index.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if idx == 0 {
                let file = std::path::Path::new(&cwd).join("a.txt");
                std::fs::write(&file, "two\n").unwrap();
                let change = CallChange {
                    path: file.to_string_lossy().into_owned(),
                    new_path: None,
                    before: ReviewContent::Bytes(b"one\n".to_vec().into()),
                    after: ReviewContent::Bytes(b"two\n".to_vec().into()),
                };
                tool.record_call("call-1", run.thread.as_str(), &cwd, vec![change]).await;
            } else {
                let file = std::path::Path::new(&cwd).join("b.txt");
                std::fs::write(&file, "second\n").unwrap();
                let change = CallChange {
                    path: file.to_string_lossy().into_owned(),
                    new_path: None,
                    before: ReviewContent::Absent,
                    after: ReviewContent::Bytes(b"second\n".to_vec().into()),
                };
                tool.record_call("call-2", run.thread.as_str(), &cwd, vec![change]).await;
            }
            let mut result = mixdog_agent::agent_tool::flow::seams::TurnResult::default();
            result.content = if idx == 0 { "done" } else { "wake done" }.into();
            RunOutcome::Completed(Box::new(result))
        })
    }));
    let directory = SessionDirectory::new(deps);
    let handle = start_thread(&directory).await;
    let input = json!({ "prompt": "start", "options": { "clientSubmissionId": "desktop-submit-1" } });
    handle.request(request("turn/start", json!({ "threadId": handle.id, "opId": "op-1", "input": input }), "op-1")).await.expect("turn/start");
    let ends = || -> Vec<Value> {
        rig.store
            .records(&handle.id)
            .into_iter()
            .filter_map(|(_, record)| match record {
                mixdog_store::schema::record::Record::Item(row) => match row.body {
                    mixdog_store::schema::blob::Slot::Inline(body) if body["kind"] == "turndone" => Some(body),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    };
    review.sealed.notified().await;
    let first_ends = eventually_on!(&[&rig.store.committed, &handle.cell.stepped], || { (ends().len() == 1 && idle(&handle)).then(ends) }).await;
    assert_eq!(first_ends[0]["checkpointId"], json!("desktop-submit-1"), "{first_ends:?}");
    let cp1_initial = review
        .turn_changes(handle.id.as_str(), ChangesRead { checkpoint_id: "desktop-submit-1".into(), patch: true, file: None })
        .await
        .expect("turn 1 change record");
    let cp1_initial_text = Value::Object(cp1_initial).to_string();
    assert!(cp1_initial_text.contains("a.txt") && cp1_initial_text.contains("+two"), "{cp1_initial_text}");

    directory.finished(&handle.id, "shell", "job-1", "completed", "Async shell task job-1 finished.".into()).await;
    review.sealed.notified().await;
    let all_ends = eventually_on!(&[&rig.store.committed, &handle.cell.stepped], || { (ends().len() == 2 && idle(&handle)).then(ends) }).await;
    assert_eq!(all_ends[0]["checkpointId"], json!("desktop-submit-1"), "{all_ends:?}");
    let cp2 = all_ends[1]["checkpointId"].as_str().expect("wake turndone checkpointId");
    assert!(!cp2.is_empty() && cp2 != "desktop-submit-1", "wake turndone must have its own distinct checkpointId: {all_ends:?}");

    let cp2_changes =
        review.turn_changes(handle.id.as_str(), ChangesRead { checkpoint_id: cp2.to_owned(), patch: true, file: None }).await.expect("wake turn change record");
    let cp2_files: Vec<&str> = cp2_changes["files"].as_array().unwrap().iter().filter_map(|f| f["path"].as_str()).collect();
    assert_eq!(cp2_files, vec!["b.txt"], "{cp2_changes:?}");
    let cp2_text = Value::Object(cp2_changes).to_string();
    assert!(cp2_text.contains("+second") && !cp2_text.contains("a.txt"), "{cp2_text}");

    // Turn 1's sealed change record remains unchanged with only a.txt.
    let cp1_after = review
        .turn_changes(handle.id.as_str(), ChangesRead { checkpoint_id: "desktop-submit-1".into(), patch: true, file: None })
        .await
        .expect("turn 1 change record after wake");
    let cp1_files: Vec<&str> = cp1_after["files"].as_array().unwrap().iter().filter_map(|f| f["path"].as_str()).collect();
    assert_eq!(cp1_files, vec!["a.txt"], "{cp1_after:?}");
    let cp1_after_text = Value::Object(cp1_after).to_string();
    assert!(cp1_after_text.contains("+two") && !cp1_after_text.contains("b.txt"), "{cp1_after_text}");
}

/// Live turn end and replayed/reloaded transcript both carry sealed `changes` on `ThreadItem::TurnEnd`
/// matching `getTurnChanges` for a file-edit turn and a shell-only turn, and omit `changes` when a turn
/// makes no file changes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup: a git workspace and file writes")]
async fn turn_end_carries_sealed_changes_for_edit_shell_replay_and_none_when_unchanged() {
    use mixdog_core_api::turn_review::{CallChange, ChangesRead, ReviewContent, TurnReviewApi};
    let rig = Rig::new();
    let ws = tempfile::tempdir().unwrap();
    let root = ws.path().canonicalize().unwrap().to_string_lossy().trim_start_matches(r"\\?\").to_owned();
    crate::session::worktree::worktree_tests::copy_a_one_repo(std::path::Path::new(&root));

    let cwd = root.clone();
    let mut deps = rig.deps_parts(rig.store.clone());
    let review = Arc::new(SealWatch { inner: deps.turn_review.clone(), sealed: tokio::sync::Notify::new() });
    deps.turn_review = review.clone();
    let deps = Arc::new(deps);
    let tool = review.clone();
    let turn_index = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    rig.set_script(Arc::new(move |run| {
        let (cwd, tool, turn_index) = (cwd.clone(), tool.clone(), turn_index.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.review.start(&cwd);
            assert!(run.review.ready().await.is_some(), "a baseline");
            let idx = turn_index.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match idx {
                0 => {
                    let file = std::path::Path::new(&cwd).join("a.txt");
                    std::fs::write(&file, "two\n").unwrap();
                    let change = CallChange {
                        path: file.to_string_lossy().into_owned(),
                        new_path: None,
                        before: ReviewContent::Bytes(b"one\n".to_vec().into()),
                        after: ReviewContent::Bytes(b"two\n".to_vec().into()),
                    };
                    tool.record_call("call-1", run.thread.as_str(), &cwd, vec![change]).await;
                }
                1 => {
                    // Shell-only turn: write directly on disk and notify change without file-tool recording.
                    std::fs::write(std::path::Path::new(&cwd).join("a.txt"), "two\nthree\n").unwrap();
                    std::fs::write(std::path::Path::new(&cwd).join("shell.txt"), "from shell\n").unwrap();
                    tool.note_change(Some(&[cwd.clone()]));
                }
                _ => {}
            }
            let mut result = mixdog_agent::agent_tool::flow::seams::TurnResult::default();
            result.content = format!("turn-{idx}");
            RunOutcome::Completed(Box::new(result))
        })
    }));

    let directory = SessionDirectory::new(deps);
    let handle = start_thread(&directory).await;
    let live_ends = |h: &SessionHandle| -> Vec<(Option<String>, Option<mixdog_protocol::TurnEndChanges>)> {
        h.cell
            .view
            .load_full()
            .items
            .iter()
            .filter_map(|item| match item.as_ref() {
                ThreadItem::TurnEnd { checkpoint_id, changes, .. } => Some((checkpoint_id.clone(), changes.clone())),
                _ => None,
            })
            .collect()
    };

    for (idx, (cp, op)) in [("cp-edit", "op-1"), ("cp-shell", "op-2"), ("cp-none", "op-3")].into_iter().enumerate() {
        let input = json!({ "prompt": format!("turn {idx}"), "options": { "clientSubmissionId": cp } });
        handle.request(request("turn/start", json!({ "threadId": handle.id, "opId": op, "input": input }), op)).await.expect("turn/start");
        // Wait for the real Git seal itself (which may outlive `TURN_CLEANUP_SETTLE` under load)
        // and for any late-sealed `TurnEnd.changes` amend to land before reading `turn_changes`.
        review.sealed.notified().await;
        let expect_changes = idx < 2;
        eventually_on!(&[&rig.store.committed, &handle.cell.stepped], || {
            let ends = live_ends(&handle);
            // Settled, not only idle: the reload below reads the store, which holds a turn's end only then.
            (ends.len() == idx + 1 && (!expect_changes || ends[idx].1.is_some()) && settled_idle(&handle)).then_some(())
        })
        .await;
    }

    let ends = live_ends(&handle);
    assert_eq!(ends.len(), 3, "{ends:?}");

    // Turn 1 (edit): TurnEnd.changes equals what getTurnChanges returns.
    let edit_reply = review.turn_changes(handle.id.as_str(), ChangesRead { checkpoint_id: "cp-edit".into(), patch: false, file: None }).await.unwrap();
    let edit_expected = super::super::turn_snapshot::turn_end_changes_from_reply(&edit_reply);
    assert!(edit_expected.is_some(), "edit turn has changes: {edit_reply:?}");
    assert_eq!(ends[0], (Some("cp-edit".to_owned()), edit_expected.clone()));

    // Turn 2 (shell-only): TurnEnd.changes carries shell-made files and equals getTurnChanges.
    let shell_reply = review.turn_changes(handle.id.as_str(), ChangesRead { checkpoint_id: "cp-shell".into(), patch: false, file: None }).await.unwrap();
    let shell_expected = super::super::turn_snapshot::turn_end_changes_from_reply(&shell_reply);
    let shell_changes = shell_expected.as_ref().unwrap_or_else(|| panic!("shell-only turn has changes: {shell_reply:?}"));
    let shell_paths: Vec<&str> = shell_changes.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(shell_paths, vec!["a.txt", "shell.txt"], "{shell_changes:?}");
    for file in &shell_changes.files {
        assert_eq!(file.outside_tools, Some(true), "{file:?}");
        assert_eq!(file.reason, None, "captured shell row is revertable and carries no blocker reason: {file:?}");
    }
    assert_eq!(ends[1], (Some("cp-shell".to_owned()), shell_expected.clone()));

    // Turn 3 (unchanged): TurnEnd.changes is absent.
    let none_reply = review.turn_changes(handle.id.as_str(), ChangesRead { checkpoint_id: "cp-none".into(), patch: false, file: None }).await.unwrap();
    assert_eq!(none_reply["status"], json!("none"), "{none_reply:?}");
    assert_eq!(ends[2], (Some("cp-none".to_owned()), None));

    // Reload/replay from durable store carries the exact same TurnEnd.changes.
    let reloaded = SessionDirectory::new(rig.deps_on(rig.store.clone()));
    let reopened = reloaded.open_handle(&handle.id, &CallContext::internal("test")).await.expect("reopen from store");
    assert_eq!(live_ends(&reopened), ends);
}

#[tokio::test]
async fn stored_coded_notice_survives_session_restore_with_code_params_and_detail() {
    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let payload = mixdog_agent::env::NoticePayload::new("acp-mid-turn-summary-failed")
                .param("agent", "Antigravity")
                .param("reason", "timeout")
                .detail("The operation was aborted due to timeout");
            run.port
                .coded_notice(
                    "Mixdog could not summarize the conversation mid-turn for Antigravity (timed out); continuing in the current session.".into(),
                    mixdog_agent::env::Tone::Warn,
                    payload,
                )
                .await
                .expect("coded notice");
            let mut result = mixdog_agent::agent_tool::flow::seams::TurnResult::default();
            result.content = "done".into();
            RunOutcome::Completed(Box::new(result))
        })
    }));

    let directory = SessionDirectory::new(rig.deps_on(rig.store.clone()));
    let handle = start_thread(&directory).await;
    turn(&handle, "check coded notice restore", "op-coded-notice").await;
    eventually_on!(&[&rig.store.committed, &handle.cell.stepped], || idle(&handle).then_some(())).await;

    let find_coded_notice = |h: &SessionHandle| {
        h.cell.view.load_full().items.iter().find_map(|item| match item.as_ref() {
            ThreadItem::StatusRow { kind, meta, .. } if kind == "notice" => Some((
                meta.detail.clone(),
                meta.ext.get("code").cloned(),
                meta.ext.get("params").cloned(),
                meta.ext.get("tone").cloned(),
                meta.ext.get("text").cloned(),
            )),
            _ => None,
        })
    };

    let live = find_coded_notice(&handle).expect("live notice row");
    assert_eq!(live.0.as_deref(), Some("The operation was aborted due to timeout"));
    assert_eq!(live.1, Some(json!("acp-mid-turn-summary-failed")));
    assert_eq!(live.2, Some(json!({ "agent": "Antigravity", "reason": "timeout" })));
    assert_eq!(live.3, Some(json!("warn")));
    assert_eq!(live.4, Some(json!("Mixdog could not summarize the conversation mid-turn for Antigravity (timed out); continuing in the current session.")));

    let reloaded = SessionDirectory::new(rig.deps_on(rig.store.clone()));
    let reopened = reloaded.open_handle(&handle.id, &CallContext::internal("test")).await.expect("reopen from store");
    assert_eq!(find_coded_notice(&reopened), Some(live));
}

#[tokio::test]
async fn safety_refusal_completion_emits_coded_safety_refusal_notice() {
    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let mut result = mixdog_agent::agent_tool::flow::seams::TurnResult::default();
            result.termination = Some(mixdog_agent::response::Termination::Refusal);
            RunOutcome::Completed(Box::new(result))
        })
    }));

    let directory = SessionDirectory::new(rig.deps_on(rig.store.clone()));
    let handle = start_thread(&directory).await;
    turn(&handle, "trigger refusal", "op-refusal").await;
    eventually_on!(&[&rig.store.committed, &handle.cell.stepped], || idle(&handle).then_some(())).await;

    let notice = handle
        .cell
        .view
        .load_full()
        .items
        .iter()
        .find_map(|item| match item.as_ref() {
            ThreadItem::StatusRow { kind, meta, .. } if kind == "notice" => {
                Some((meta.ext.get("code").cloned(), meta.ext.get("tone").cloned(), meta.ext.get("text").cloned()))
            }
            _ => None,
        })
        .expect("safety refusal notice row");
    assert_eq!(notice.0, Some(json!("safety-refusal")));
    assert_eq!(notice.1, Some(json!("warn")));
    assert_eq!(notice.2, Some(json!("The model refused to respond (safety refusal) — retry or rephrase your prompt.")));
}

/// Regression (Item 5): after a turn's changes are undone or its change history is cleared,
/// reloading (`thread/read`, cold open, and `thread/items/list`) must reflect the live review state
/// (`state: "reverted"`, or omitting `changes` when the record is gone) so frame 1 matches `getTurnChanges`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup: a git workspace and file writes")]
async fn reloaded_turn_end_changes_reflects_undone_and_cleared_turn_review_state() {
    use mixdog_core_api::turn_review::{CallChange, ChangesRead, ReviewContent, TurnReviewApi};
    use mixdog_protocol::TurnEndChangeState;

    let rig = Rig::new();
    let ws = tempfile::tempdir().unwrap();
    let root = ws.path().canonicalize().unwrap().to_string_lossy().trim_start_matches(r"\\?\").to_owned();
    crate::session::worktree::worktree_tests::copy_a_one_repo(std::path::Path::new(&root));

    let cwd = root.clone();
    let mut deps = rig.deps_parts(rig.store.clone());
    let review = Arc::new(SealWatch { inner: deps.turn_review.clone(), sealed: tokio::sync::Notify::new() });
    deps.turn_review = review.clone();
    let deps = Arc::new(deps);
    let tool = review.clone();
    rig.set_script(Arc::new(move |run| {
        let (cwd, tool) = (cwd.clone(), tool.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.review.start(&cwd);
            assert!(run.review.ready().await.is_some(), "a baseline");
            let file = std::path::Path::new(&cwd).join("a.txt");
            std::fs::write(&file, "two\n").unwrap();
            let change = CallChange {
                path: file.to_string_lossy().into_owned(),
                new_path: None,
                before: ReviewContent::Bytes(b"one\n".to_vec().into()),
                after: ReviewContent::Bytes(b"two\n".to_vec().into()),
            };
            tool.record_call("call-1", run.thread.as_str(), &cwd, vec![change]).await;
            std::fs::write(std::path::Path::new(&cwd).join("gen.txt"), "from shell\n").unwrap();
            tool.note_change(Some(&[cwd.clone()]));
            let mut result = mixdog_agent::agent_tool::flow::seams::TurnResult::default();
            result.content = "done".into();
            RunOutcome::Completed(Box::new(result))
        })
    }));

    let directory = SessionDirectory::new(deps.clone());
    let handle = start_thread(&directory).await;
    let first_end = |h: &SessionHandle| -> Option<mixdog_protocol::TurnEndChanges> {
        h.cell.view.load_full().items.iter().find_map(|item| match item.as_ref() {
            ThreadItem::TurnEnd { changes, .. } => changes.clone(),
            _ => None,
        })
    };

    let input = json!({ "prompt": "edit + shell", "options": { "clientSubmissionId": "cp-undo" } });
    handle.request(request("turn/start", json!({ "threadId": handle.id, "opId": "op-1", "input": input }), "op-1")).await.expect("turn/start");
    review.sealed.notified().await;
    eventually_on!(&[&rig.store.committed, &handle.cell.stepped], || { (first_end(&handle).is_some() && idle(&handle)).then_some(()) }).await;

    let before_reply = review.turn_changes(handle.id.as_str(), ChangesRead { checkpoint_id: "cp-undo".into(), patch: false, file: None }).await.unwrap();
    let rev = before_reply["revision"].as_f64().unwrap();
    let live_before = first_end(&handle).expect("live changes present");
    assert_eq!(live_before.files[0].state, Some(TurnEndChangeState::Applied));
    assert_eq!(live_before.files[1].outside_tools, Some(true));
    assert_eq!(live_before.files[1].state, Some(TurnEndChangeState::Applied));
    assert_eq!(live_before.files[1].reason, None, "captured shell row is revertable and has no non-revertable reason");

    // Undo the turn via `revert_turn_changes` (Device A) and propagate the authoritative reply
    // to the session (same path as `ThreadScmService::mutate_changes`).
    let undone_reply = review.revert_turn_changes(handle.id.as_str(), "cp-undo", None, rev).await.unwrap();
    let expected_undone = super::super::turn_snapshot::turn_end_changes_from_reply(&undone_reply).expect("undone changes");
    assert_eq!(expected_undone.files[0].state, Some(TurnEndChangeState::Reverted));
    assert_eq!(expected_undone.files[1].state, Some(TurnEndChangeState::Reverted));
    directory.update_turn_end_changes(&handle.id, "cp-undo".into(), Some(expected_undone.clone())).await;

    // Device B subscribed to the live feed receives an `item/completed` with the reverted TurnEnd.
    let notified_undone = rig.feeds.history(handle.id.as_str()).into_iter().rev().find_map(|(_, frame)| {
        (frame["method"] == "item/completed" && frame["params"]["item"]["type"] == "turnEnd")
            .then(|| frame["params"]["item"].get("changes"))
            .flatten()
            .and_then(|v| serde_json::from_value::<mixdog_protocol::TurnEndChanges>(v.clone()).ok())
    });
    assert_eq!(notified_undone, Some(expected_undone.clone()), "Device B subscriber must receive reverted TurnEnd");

    // Warm read (`thread/read` on already-loaded handle) serves the updated stored state.
    let Reply::Value(warm_read) = handle.request(request("thread/read", json!({ "threadId": handle.id }), "op-read")).await.expect("thread/read") else {
        panic!("expected Reply::Value")
    };
    let warm_end_changes: mixdog_protocol::TurnEndChanges = warm_read["items"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|item| (item["type"] == "turnEnd").then(|| item.get("changes")).flatten())
        .map(|v| serde_json::from_value(v.clone()).expect("TurnEndChanges"))
        .expect("warm read TurnEnd has changes");
    assert_eq!(warm_end_changes, expected_undone);

    /// Review wrapper that fails/hangs if any read path ever calls `turn_changes`.
    struct NoReadReview {
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }
    #[async_trait::async_trait]
    impl TurnReviewApi for NoReadReview {
        async fn record_call(&self, _: &str, _: &str, _: &str, _: Vec<CallChange>) {}
        async fn record_tool_changes(&self, _: &str, _: &str, _: Vec<CallChange>) {}
        fn take_call_diff(&self, _: &str) -> Option<String> {
            None
        }
        fn note_change(&self, _: Option<&[String]>) {}
        async fn begin_turn(&self, _: &str, _: &str, _: mixdog_core_api::turn_review::TurnOpen) -> Option<mixdog_core_api::turn_review::TurnToken> {
            None
        }
        fn close_turn(&self, _: &str, _: &str) {}
        async fn complete_turn(&self, _: &str, _: Option<&mixdog_core_api::turn_review::TurnToken>) -> bool {
            false
        }
        fn begin_agent_review(&self, _: &str, _: &str, _: &str, _: &str) -> Option<Box<dyn mixdog_core_api::turn_review::AgentReview>> {
            None
        }
        fn forget_session(&self, _: &str) {}
        async fn turn_review_diff(&self, _: &str, _: &str, _: mixdog_core_api::turn_review::ReviewRead) -> mixdog_core_api::turn_review::Reply {
            Default::default()
        }
        async fn turn_review_file_patch(&self, _: &str, _: &str, _: &str) -> mixdog_core_api::turn_review::Reply {
            Default::default()
        }
        async fn session_review_diff(&self, _: &str, _: &str) -> mixdog_core_api::turn_review::Reply {
            Default::default()
        }
        async fn session_review_file_patch(&self, _: &str, _: &str, _: &str, _: &str) -> mixdog_core_api::turn_review::Reply {
            Default::default()
        }
        async fn revert_turn_review(
            &self,
            _: &str,
            _: &str,
            _: &str,
        ) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
            Ok(Default::default())
        }
        async fn revert_turn_review_file(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
        ) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
            Ok(Default::default())
        }
        async fn turn_changes(&self, _: &str, _: ChangesRead) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::future::pending().await
        }
        async fn revert_turn_changes(
            &self,
            _: &str,
            _: &str,
            _: Option<&str>,
            _: f64,
        ) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
            Ok(Default::default())
        }
        async fn reapply_turn_changes(
            &self,
            _: &str,
            _: &str,
            _: Option<&str>,
            _: f64,
        ) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
            Ok(Default::default())
        }
        async fn clear_change_history(&self, _: &str) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
            Ok(Default::default())
        }
    }

    // Cold reload on Device B (fresh SessionDirectory with a blocking review stub) serves the
    // persisted reverted state with zero review reads across cold open, `thread/read`, and `thread/items/list`.
    let read_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut reload_deps = rig.deps_parts(rig.store.clone());
    reload_deps.turn_review = Arc::new(NoReadReview { calls: read_calls.clone() });
    let reloaded = SessionDirectory::new(Arc::new(reload_deps));
    let reopened = awaiting(|| "cold open must not wait on turn_review".to_owned(), reloaded.open_handle(&handle.id, &CallContext::internal("test")))
        .await
        .expect("reopen");
    assert_eq!(first_end(&reopened), Some(expected_undone.clone()));

    let Reply::Value(listed) = awaiting(
        || "items/list must not wait on turn_review".to_owned(),
        reloaded.request(request("thread/items/list", json!({ "threadId": handle.id, "limit": 20 }), "op-list")),
    )
    .await
    .expect("thread/items/list") else {
        panic!("expected Reply::Value")
    };
    let listed_changes: mixdog_protocol::TurnEndChanges = listed["data"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|item| (item["type"] == "turnEnd").then(|| item.get("changes")).flatten())
        .map(|v| serde_json::from_value(v.clone()).expect("TurnEndChanges"))
        .expect("items/list TurnEnd has changes");
    assert_eq!(listed_changes, expected_undone);
    assert_eq!(read_calls.load(std::sync::atomic::Ordering::SeqCst), 0, "no read path may call turn_changes");

    // Clearing change history via the actor (`thread/clearSessionChangeHistory`) removes stored
    // `changes` durably so cold reload omits `changes` without touching `turn_review`.
    handle.request(request("thread/clearSessionChangeHistory", json!({ "threadId": handle.id }), "op-clear")).await.expect("clearSessionChangeHistory");
    let mut cleared_deps = rig.deps_parts(rig.store.clone());
    cleared_deps.turn_review = Arc::new(NoReadReview { calls: read_calls.clone() });
    let reloaded_cleared = SessionDirectory::new(Arc::new(cleared_deps));
    let reopened_cleared = reloaded_cleared.open_handle(&handle.id, &CallContext::internal("test")).await.expect("reopen cleared");
    assert_eq!(first_end(&reopened_cleared), None);
    assert_eq!(read_calls.load(std::sync::atomic::Ordering::SeqCst), 0, "cleared reload must not call turn_changes");
}

/// Regression (Round 3 / Round 4a): opening a conversation with many changed turns and reading
/// its history (`open_handle`, `thread/read`, `thread/resume`, `thread/items/list`, `thread/turns/list`)
/// performs zero `turn_changes` reads and never blocks on an unanswered review.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup: a git workspace and file writes")]
async fn opening_a_conversation_with_many_changed_turns_performs_no_review_read_and_no_git_process() {
    use mixdog_core_api::turn_review::CallChange;
    use mixdog_core_api::turn_review::ChangesRead;
    use mixdog_core_api::turn_review::ReviewContent;
    use mixdog_core_api::turn_review::TurnReviewApi;

    let rig = Rig::new();
    let ws = tempfile::tempdir().unwrap();
    let root = ws.path().canonicalize().unwrap().to_string_lossy().trim_start_matches(r"\\?\").to_owned();
    crate::session::worktree::worktree_tests::copy_empty_repo(std::path::Path::new(&root));
    let cwd = root.clone();
    let mut deps = rig.deps_parts(rig.store.clone());
    let review = Arc::new(SealWatch { inner: deps.turn_review.clone(), sealed: tokio::sync::Notify::new() });
    deps.turn_review = review.clone();
    let deps = Arc::new(deps);
    let tool = review.clone();
    let seq = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    rig.set_script(Arc::new(move |run| {
        let (cwd, tool, seq) = (cwd.clone(), tool.clone(), seq.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let idx = seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            run.review.start(&cwd);
            assert!(run.review.ready().await.is_some());
            let name = format!("f{idx}.txt");
            let file = std::path::Path::new(&cwd).join(&name);
            let after = format!("turn {idx}\n");
            std::fs::write(&file, &after).unwrap();
            tool.record_call(
                &format!("call-{idx}"),
                run.thread.as_str(),
                &cwd,
                vec![CallChange {
                    path: file.to_string_lossy().into_owned(),
                    new_path: None,
                    before: ReviewContent::Absent,
                    after: ReviewContent::Bytes(after.into_bytes().into()),
                }],
            )
            .await;
            let mut result = mixdog_agent::agent_tool::flow::seams::TurnResult::default();
            result.content = format!("done {idx}");
            RunOutcome::Completed(Box::new(result))
        })
    }));

    let directory = SessionDirectory::new(deps);
    let handle = start_thread(&directory).await;
    let end_count = |h: &SessionHandle| -> usize {
        h.cell.view.load_full().items.iter().filter(|item| matches!(item.as_ref(), ThreadItem::TurnEnd { changes: Some(_), .. })).count()
    };
    for idx in 1..=5 {
        let input = json!({ "prompt": format!("turn {idx}"), "options": { "clientSubmissionId": format!("cp-{idx}") } });
        handle
            .request(request("turn/start", json!({ "threadId": handle.id, "opId": format!("op-{idx}"), "input": input }), &format!("op-{idx}")))
            .await
            .expect("turn/start");
        eventually_on!(&[&rig.store.committed, &handle.cell.stepped], || (end_count(&handle) >= idx && idle(&handle)).then_some(())).await;
    }
    // A late seal's `changes` is shown as soon as its amend is accepted; the cold open reads what was saved. The amend's own
    // step shows it before it counts it unsaved, so that step ends first.
    caught_up(&handle).await;
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.unacked.load(std::sync::atomic::Ordering::SeqCst) == 0).then_some(())).await;

    struct BlockingReview {
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }
    #[async_trait::async_trait]
    impl TurnReviewApi for BlockingReview {
        async fn record_call(&self, _: &str, _: &str, _: &str, _: Vec<CallChange>) {}
        async fn record_tool_changes(&self, _: &str, _: &str, _: Vec<CallChange>) {}
        fn take_call_diff(&self, _: &str) -> Option<String> {
            None
        }
        fn note_change(&self, _: Option<&[String]>) {}
        async fn begin_turn(&self, _: &str, _: &str, _: mixdog_core_api::turn_review::TurnOpen) -> Option<mixdog_core_api::turn_review::TurnToken> {
            None
        }
        fn close_turn(&self, _: &str, _: &str) {}
        async fn complete_turn(&self, _: &str, _: Option<&mixdog_core_api::turn_review::TurnToken>) -> bool {
            false
        }
        fn begin_agent_review(&self, _: &str, _: &str, _: &str, _: &str) -> Option<Box<dyn mixdog_core_api::turn_review::AgentReview>> {
            None
        }
        fn forget_session(&self, _: &str) {}
        async fn turn_review_diff(&self, _: &str, _: &str, _: mixdog_core_api::turn_review::ReviewRead) -> mixdog_core_api::turn_review::Reply {
            Default::default()
        }
        async fn turn_review_file_patch(&self, _: &str, _: &str, _: &str) -> mixdog_core_api::turn_review::Reply {
            Default::default()
        }
        async fn session_review_diff(&self, _: &str, _: &str) -> mixdog_core_api::turn_review::Reply {
            Default::default()
        }
        async fn session_review_file_patch(&self, _: &str, _: &str, _: &str, _: &str) -> mixdog_core_api::turn_review::Reply {
            Default::default()
        }
        async fn revert_turn_review(
            &self,
            _: &str,
            _: &str,
            _: &str,
        ) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
            Ok(Default::default())
        }
        async fn revert_turn_review_file(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
        ) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
            Ok(Default::default())
        }
        async fn turn_changes(&self, _: &str, _: ChangesRead) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::future::pending().await
        }
        async fn revert_turn_changes(
            &self,
            _: &str,
            _: &str,
            _: Option<&str>,
            _: f64,
        ) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
            Ok(Default::default())
        }
        async fn reapply_turn_changes(
            &self,
            _: &str,
            _: &str,
            _: Option<&str>,
            _: f64,
        ) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
            Ok(Default::default())
        }
        async fn clear_change_history(&self, _: &str) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
            Ok(Default::default())
        }
    }

    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut cold_deps = rig.deps_parts(rig.store.clone());
    cold_deps.turn_review = Arc::new(BlockingReview { calls: calls.clone() });
    let cold_dir = SessionDirectory::new(Arc::new(cold_deps));
    let reopened = awaiting(|| "cold open must not await turn_review".to_owned(), cold_dir.open_handle(&handle.id, &CallContext::internal("test")))
        .await
        .expect("open_handle");
    assert_eq!(end_count(&reopened), 5);

    let Reply::Value(read_val) =
        awaiting(|| "thread/read".to_owned(), reopened.request(request("thread/read", json!({ "threadId": handle.id }), "op-r"))).await.expect("thread/read")
    else {
        panic!("expected Reply::Value")
    };
    let read_ends = read_val["items"].as_array().unwrap().iter().filter(|i| i["type"] == "turnEnd" && i.get("changes").is_some()).count();
    assert_eq!(read_ends, 5);

    let Reply::Value(list_val) =
        awaiting(|| "thread/items/list".to_owned(), cold_dir.request(request("thread/items/list", json!({ "threadId": handle.id, "limit": 50 }), "op-l")))
            .await
            .expect("thread/items/list")
    else {
        panic!("expected Reply::Value")
    };
    let listed_ends = list_val["data"].as_array().unwrap().iter().filter(|i| i["type"] == "turnEnd" && i.get("changes").is_some()).count();
    assert_eq!(listed_ends, 5);

    let Reply::Value(turns_val) =
        awaiting(|| "thread/turns/list".to_owned(), cold_dir.request(request("thread/turns/list", json!({ "threadId": handle.id }), "op-t")))
            .await
            .expect("thread/turns/list")
    else {
        panic!("expected Reply::Value")
    };
    assert!(turns_val["data"].as_array().is_some_and(|t| t.len() == 5));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0, "no read path may call turn_changes");
}

/// Regression (Round 4c): a turn end published without `changes` because sealing missed the settle
/// deadline receives its `changes` durably and notifies live subscribers once the seal completes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup: a git workspace and file writes")]
async fn a_turn_end_published_without_changes_gains_them_when_seal_completes_late() {
    use mixdog_core_api::turn_review::CallChange;
    use mixdog_core_api::turn_review::ChangesRead;
    use mixdog_core_api::turn_review::ReviewContent;
    use mixdog_core_api::turn_review::TurnReviewApi;

    struct DelayedSealReview {
        inner: Arc<dyn TurnReviewApi>,
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }
    #[async_trait::async_trait]
    impl TurnReviewApi for DelayedSealReview {
        async fn record_call(&self, a: &str, b: &str, c: &str, d: Vec<CallChange>) {
            self.inner.record_call(a, b, c, d).await;
        }
        async fn record_tool_changes(&self, a: &str, b: &str, c: Vec<CallChange>) {
            self.inner.record_tool_changes(a, b, c).await;
        }
        fn take_call_diff(&self, a: &str) -> Option<String> {
            self.inner.take_call_diff(a)
        }
        fn note_change(&self, a: Option<&[String]>) {
            self.inner.note_change(a);
        }
        async fn begin_turn(&self, a: &str, b: &str, c: mixdog_core_api::turn_review::TurnOpen) -> Option<mixdog_core_api::turn_review::TurnToken> {
            self.inner.begin_turn(a, b, c).await
        }
        fn close_turn(&self, a: &str, b: &str) {
            self.inner.close_turn(a, b);
        }
        async fn complete_turn(&self, a: &str, b: Option<&mixdog_core_api::turn_review::TurnToken>) -> bool {
            self.entered.notify_one();
            self.release.notified().await;
            self.inner.complete_turn(a, b).await
        }
        fn begin_agent_review(&self, a: &str, b: &str, c: &str, d: &str) -> Option<Box<dyn mixdog_core_api::turn_review::AgentReview>> {
            self.inner.begin_agent_review(a, b, c, d)
        }
        fn forget_session(&self, a: &str) {
            self.inner.forget_session(a);
        }
        async fn turn_review_diff(&self, a: &str, b: &str, c: mixdog_core_api::turn_review::ReviewRead) -> mixdog_core_api::turn_review::Reply {
            self.inner.turn_review_diff(a, b, c).await
        }
        async fn turn_review_file_patch(&self, a: &str, b: &str, c: &str) -> mixdog_core_api::turn_review::Reply {
            self.inner.turn_review_file_patch(a, b, c).await
        }
        async fn session_review_diff(&self, a: &str, b: &str) -> mixdog_core_api::turn_review::Reply {
            self.inner.session_review_diff(a, b).await
        }
        async fn session_review_file_patch(&self, a: &str, b: &str, c: &str, d: &str) -> mixdog_core_api::turn_review::Reply {
            self.inner.session_review_file_patch(a, b, c, d).await
        }
        async fn revert_turn_review(
            &self,
            a: &str,
            b: &str,
            c: &str,
        ) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
            self.inner.revert_turn_review(a, b, c).await
        }
        async fn revert_turn_review_file(
            &self,
            a: &str,
            b: &str,
            c: &str,
            d: &str,
        ) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
            self.inner.revert_turn_review_file(a, b, c, d).await
        }
        async fn turn_changes(&self, a: &str, b: ChangesRead) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
            self.inner.turn_changes(a, b).await
        }
        async fn revert_turn_changes(
            &self,
            a: &str,
            b: &str,
            c: Option<&str>,
            d: f64,
        ) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
            self.inner.revert_turn_changes(a, b, c, d).await
        }
        async fn reapply_turn_changes(
            &self,
            a: &str,
            b: &str,
            c: Option<&str>,
            d: f64,
        ) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
            self.inner.reapply_turn_changes(a, b, c, d).await
        }
        async fn clear_change_history(&self, a: &str) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
            self.inner.clear_change_history(a).await
        }
    }

    let rig = Rig::new();
    let ws = tempfile::tempdir().unwrap();
    let root = ws.path().canonicalize().unwrap().to_string_lossy().trim_start_matches(r"\\?\").to_owned();
    crate::session::worktree::worktree_tests::copy_empty_repo(std::path::Path::new(&root));
    let cwd = root.clone();
    let mut deps = rig.deps_parts(rig.store.clone());
    let review = Arc::new(DelayedSealReview { inner: deps.turn_review.clone(), entered: tokio::sync::Notify::new(), release: tokio::sync::Notify::new() });
    deps.turn_review = review.clone();
    let deps = Arc::new(deps);
    let tool = review.clone();
    rig.set_script(Arc::new(move |run| {
        let (cwd, tool) = (cwd.clone(), tool.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.review.start(&cwd);
            assert!(run.review.ready().await.is_some());
            let file = std::path::Path::new(&cwd).join("late.txt");
            std::fs::write(&file, "late\n").unwrap();
            tool.record_call(
                "call-late",
                run.thread.as_str(),
                &cwd,
                vec![CallChange {
                    path: file.to_string_lossy().into_owned(),
                    new_path: None,
                    before: ReviewContent::Absent,
                    after: ReviewContent::Bytes(b"late\n".to_vec().into()),
                }],
            )
            .await;
            let mut result = mixdog_agent::agent_tool::flow::seams::TurnResult::default();
            result.content = "done".into();
            RunOutcome::Completed(Box::new(result))
        })
    }));

    let directory = SessionDirectory::new(deps);
    let handle = start_thread(&directory).await;
    let first_end = |h: &SessionHandle| -> Option<Option<mixdog_protocol::TurnEndChanges>> {
        h.cell.view.load_full().items.iter().find_map(|item| match item.as_ref() {
            ThreadItem::TurnEnd { changes, .. } => Some(changes.clone()),
            _ => None,
        })
    };

    let input = json!({ "prompt": "slow seal", "options": { "clientSubmissionId": "cp-late" } });
    handle.request(request("turn/start", json!({ "threadId": handle.id, "opId": "op-late", "input": input }), "op-late")).await.expect("turn/start");
    // Turn settles past `TURN_CLEANUP_SETTLE` with `changes: None`.
    eventually_on!(&[&rig.store.committed, &handle.cell.stepped], || { (first_end(&handle) == Some(None) && idle(&handle)).then_some(()) }).await;

    // Now unblock the detached seal: stored TurnEnd must be amended with `changes: Some(...)`.
    review.release.notify_one();
    eventually_on!(&[&rig.store.committed, &handle.cell.stepped], || { first_end(&handle).flatten() }).await;

    let live = first_end(&handle).flatten().expect("late changes populated");
    assert_eq!(live.files.len(), 1);
    assert_eq!(live.files[0].path, "late.txt");

    // Verify cold reload sees the persisted late `changes`: shown as soon as the amend is accepted, before it is saved.
    caught_up(&handle).await;
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.unacked.load(std::sync::atomic::Ordering::SeqCst) == 0).then_some(())).await;
    let reloaded = SessionDirectory::new(rig.deps_on(rig.store.clone()));
    let reopened = reloaded.open_handle(&handle.id, &CallContext::internal("test")).await.expect("reopen");
    assert_eq!(first_end(&reopened).flatten(), Some(live));
}

/// A completion wake that fails before `review.start` (e.g., blocked by a prompt hook) never opens
/// a turn review and must store no orphan `checkpointId` on its failed `turndone` row or input row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup: a git workspace")]
async fn a_completion_wake_that_fails_before_review_start_stores_no_orphan_checkpoint_id() {
    use mixdog_tools::exec::TaskNotifier;
    let rig = Rig::new();
    let ws = tempfile::tempdir().unwrap();
    let root = ws.path().canonicalize().unwrap().to_string_lossy().trim_start_matches(r"\\?\").to_owned();
    crate::session::worktree::worktree_tests::copy_empty_repo(std::path::Path::new(&root));
    let cwd = root.clone();
    let turn_index = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    rig.set_script(Arc::new(move |run| {
        let (cwd, turn_index) = (cwd.clone(), turn_index.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let idx = turn_index.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if idx == 0 {
                run.review.start(&cwd);
                assert!(run.review.ready().await.is_some(), "turn 1 review");
                let mut result = mixdog_agent::agent_tool::flow::seams::TurnResult::default();
                result.content = "done".into();
                RunOutcome::Completed(Box::new(result))
            } else {
                // Fail before `run.review.start` is ever called (e.g., prompt hook block).
                RunOutcome::Failed(mixdog_protocol::TurnError { message: "prompt hook blocked wake".into(), data: json!({}), provider_error: None })
            }
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let input = json!({ "prompt": "start", "options": { "clientSubmissionId": "desktop-submit-1" } });
    handle.request(request("turn/start", json!({ "threadId": handle.id, "opId": "op-1", "input": input }), "op-1")).await.expect("turn/start");
    let ends = || -> Vec<Value> {
        rig.store
            .records(&handle.id)
            .into_iter()
            .filter_map(|(_, record)| match record {
                mixdog_store::schema::record::Record::Item(row) => match row.body {
                    mixdog_store::schema::blob::Slot::Inline(body) if body["kind"] == "turndone" => Some(body),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    };
    eventually_on!(&[&rig.store.committed, &handle.cell.stepped], || (ends().len() == 1 && idle(&handle)).then_some(())).await;

    directory.finished(&handle.id, "shell", "job-1", "completed", "Async shell task job-1 finished.".into()).await;
    let all_ends = eventually_on!(&[&rig.store.committed, &handle.cell.stepped], || { (ends().len() == 2 && idle(&handle)).then(ends) }).await;
    assert_eq!(all_ends[0]["checkpointId"], json!("desktop-submit-1"), "{all_ends:?}");
    assert_eq!(all_ends[1]["status"], json!("failed"), "{all_ends:?}");
    assert!(all_ends[1].get("checkpointId").is_none(), "hook-blocked wake must not stamp an orphan checkpointId: {all_ends:?}");
}
