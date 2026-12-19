use super::*;
use crate::session::SessionDirectory;
use crate::session::testing::{Rig, lock};
use crate::session::tests::{request, start_thread, turn};
use mixdog_store::schema::blob::Slot;
use mixdog_store::schema::record::Record;
use std::sync::atomic::Ordering::SeqCst;

async fn append(handle: &SessionHandle, messages: Value) {
    handle
        .request(CoreRequest {
            method: Method("thread/inheritedRows/append"),
            params: json!({ "messages": messages }),
            op: None,
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("append");
}

fn fail_copy(rig: &Rig) {
    *lock(&rig.store.fail_when) = Some((
        Box::new(
            |record| matches!(record, Record::Meta(meta) if matches!(&meta.change, Slot::Inline(change) if change.set.contains_key("inheritedFromSessionId"))),
        ),
        false,
    ));
}

#[tokio::test(start_paused = true)]
async fn ordinary_clear_recovers_the_original_without_fitting_or_summarizing_it() {
    let rig = Rig::new();
    *lock(&rig.inherit.basis) = Some((100, 200, true));
    rig.compaction.heir_fails.store(true, SeqCst);
    let directory = SessionDirectory::new(rig.deps());
    let source = start_thread(&directory).await;
    let original = json!([{ "role": "user", "content": "question" }, { "role": "assistant", "content": "answer" }]);
    append(&source, original.clone()).await;
    source.request(request("thread/clear", json!({ "threadId": source.id, "opId": "clear" }), "clear")).await.expect("clear");
    assert!(directory.model_context(&source.id).read().await.unwrap().is_empty());
    let copies: Vec<_> = rig.store.log_ids().into_iter().filter(|id| id != &source.id).collect();
    assert_eq!(copies.len(), 1);
    let copied: Vec<_> = directory.model_context(&copies[0]).read().await.unwrap().into_iter().map(|(_, body)| body).collect();
    assert_eq!(json!(copied), original);
    assert!(lock(&rig.inherit.asked).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_clear_whose_recovery_copy_rolls_back_leaves_the_source_intact() {
    let rig = Rig::new();
    rig.store.listed.store(true, SeqCst);
    let directory = SessionDirectory::new(rig.deps());
    let source = start_thread(&directory).await;
    append(&source, json!([{ "role": "user", "content": "keep me" }])).await;
    fail_copy(&rig);
    let clear = source.request(request("thread/clear", json!({ "threadId": source.id, "opId": "clear" }), "clear")).await;
    assert!(matches!(clear, Err(CoreError::BarrierFailed { .. })), "{clear:?}");
    assert_eq!(directory.model_context(&source.id).read().await.unwrap()[0].1["content"], "keep me");
}

#[tokio::test(start_paused = true)]
async fn a_new_fork_does_not_acknowledge_a_copy_that_rolled_back() {
    let rig = Rig::new();
    rig.store.listed.store(true, SeqCst);
    let directory = SessionDirectory::new(rig.deps());
    let source = start_thread(&directory).await;
    append(&source, json!([{ "role": "user", "content": "keep me" }])).await;
    fail_copy(&rig);
    let fork = source.request(request("thread/fork", json!({ "threadId": source.id, "opId": "fork" }), "fork")).await;
    assert!(matches!(fork, Err(CoreError::BarrierFailed { .. })), "{fork:?}");
    assert_eq!(directory.loaded_ids(), [source.id.clone()]);
}

#[tokio::test(start_paused = true)]
async fn a_fork_does_not_carry_the_live_turns_precommitted_prompt() {
    use crate::session::seams::RunOutcome;
    let rig = Rig::new();
    let arrived = Arc::new(tokio::sync::Notify::new());
    let finish = Arc::new(tokio::sync::Notify::new());
    rig.set_script(Arc::new({
        let (arrived, finish) = (arrived.clone(), finish.clone());
        move |run| {
            let (arrived, finish) = (arrived.clone(), finish.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("precommitted prompt");
                arrived.notify_one();
                finish.notified().await;
                RunOutcome::Completed(Default::default())
            })
        }
    }));
    let directory = SessionDirectory::new(rig.deps());
    let source = start_thread(&directory).await;
    append(&source, json!([{ "role": "user", "content": "completed" }])).await;
    turn(&source, "in flight", "turn").await;
    arrived.notified().await;
    let fork = source.request(request("thread/fork", json!({ "threadId": source.id, "opId": "fork" }), "fork")).await;
    finish.notify_one();
    let Reply::Value(fork) = fork.expect("fork") else { panic!("fork reply") };
    let heir = ThreadId::from(fork["thread"]["id"].as_str().expect("heir id"));
    let rows = directory.model_context(&heir).read().await.expect("heir context");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1["content"], "completed");
}

#[tokio::test(start_paused = true)]
async fn a_compacting_fork_of_a_running_source_is_made_from_its_committed_turns() {
    use crate::session::seams::RunOutcome;
    let rig = Rig::new();
    let arrived = Arc::new(tokio::sync::Notify::new());
    let finish = Arc::new(tokio::sync::Notify::new());
    rig.set_script(Arc::new({
        let (arrived, finish) = (arrived.clone(), finish.clone());
        move |run| {
            let (arrived, finish) = (arrived.clone(), finish.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("precommitted prompt");
                arrived.notify_one();
                finish.notified().await;
                RunOutcome::Completed(Default::default())
            })
        }
    }));
    *lock(&rig.inherit.budget) = Some(10_000);
    *lock(&rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "summary" }), json!({ "role": "assistant", "content": "ok" })]);
    let directory = SessionDirectory::new(rig.deps());
    let source = start_thread(&directory).await;
    append(&source, json!([{ "role": "user", "content": "completed" }])).await;
    turn(&source, "in flight", "turn").await;
    arrived.notified().await;
    let fork = source.request(request("thread/fork", json!({ "threadId": source.id, "opId": "fork", "compact": true }), "fork")).await;
    finish.notify_one();
    let Reply::Value(fork) = fork.expect("a running source forks compacted") else { panic!("fork reply") };
    assert_eq!(fork["compacted"], true);
    let seen = lock(&rig.compaction.heir_seen).clone();
    let conversation = crate::session::inheritance::inheritable(seen.concat());
    let contents: Vec<&str> = conversation.iter().filter_map(|row| row["content"].as_str()).collect();
    assert_eq!(contents, ["completed"], "the compactor is given the committed turns, not the in-flight prompt");
}

/// A compacting fork whose heir drops what is bound to the source's prefix (a thinking replay, an open tool round) gives the
/// compactor the rows the fit measured, after that rebinding (`fitConversationForHeir(carrySource, ...)`), never the source's own.
#[tokio::test(start_paused = true)]
async fn a_compacting_fork_summarizes_the_rows_rebound_to_the_heirs_prefix() {
    let rig = Rig::new();
    *lock(&rig.inherit.budget) = Some(10_000);
    *lock(&rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "summary" }), json!({ "role": "assistant", "content": "ok" })]);
    let rebound = vec![json!({ "role": "user", "content": "q" }), json!({ "role": "assistant", "content": "a, its replay dropped" })];
    *lock(&rig.inherit.rebound) = Some(rebound.clone());
    let directory = SessionDirectory::new(rig.deps());
    let source = start_thread(&directory).await;
    append(&source, json!([{ "role": "user", "content": "q" }, { "role": "assistant", "content": "a, with the source's replay" }])).await;
    let fork = source.request(request("thread/fork", json!({ "threadId": source.id, "opId": "fork", "compact": true }), "fork")).await;
    let Reply::Value(fork) = fork.expect("a compacting fork") else { panic!("fork reply") };
    assert_eq!(fork["compacted"], true);
    let seen = lock(&rig.compaction.heir_seen).clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(crate::session::inheritance::inheritable(seen[0].clone()), rebound);
}

#[tokio::test(start_paused = true)]
async fn a_fork_measures_its_rows_after_the_replay_bound_to_the_old_prefix_is_removed() {
    let rig = Rig::new();
    *lock(&rig.inherit.basis) = Some((1_000, 10, true));
    let directory = SessionDirectory::new(rig.deps());
    let source = start_thread(&directory).await;
    append(&source, json!([{ "role": "user", "content": "q" }, { "role": "assistant", "content": "a" }])).await;
    source.request(request("thread/fork", json!({ "threadId": source.id, "opId": "fork" }), "fork")).await.expect("fork");
    assert_eq!(*lock(&rig.inherit.bound_after), [0], "bound before the first measurement");
}

#[tokio::test(start_paused = true)]
async fn a_fork_does_not_replay_the_sources_effort_configuration() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let source = start_thread(&directory).await;
    let snapshot = json!({ "version": 1, "provider": "openai", "model": "gpt-6", "mode": "responses", "initialEffort": "low", "effort": "high" });
    append(
        &source,
        json!([{ "role": "user", "content": "q", "meta": { "effortConfiguration": snapshot, "source": "x" } }, { "role": "assistant", "content": "a" }]),
    )
    .await;
    let Reply::Value(fork) = source.request(request("thread/fork", json!({ "threadId": source.id, "opId": "fork" }), "fork")).await.expect("fork") else {
        panic!("fork reply")
    };
    let heir = ThreadId::from(fork["thread"]["id"].as_str().expect("heir id"));
    let rows = directory.model_context(&heir).read().await.expect("heir context");
    assert_eq!(rows[0].1["content"], "q");
    assert!(rows[0].1["meta"].get("effortConfiguration").is_none(), "{}", rows[0].1);
    assert_eq!(rows[0].1["meta"]["source"], "x");
}

#[tokio::test(start_paused = true)]
async fn a_routed_fork_fits_the_destination_and_owns_its_history_as_a_root_lead() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let source_id = ThreadId::from("sess_worker_source");
    directory
        .create_with_id(
            source_id.clone(),
            json!({
                "cwd": "/ws", "provider": "source-provider", "model": "source-model", "contextTokens": 64000,
                "owner": "agent", "agent": "builder", "visibility": "agent-only", "ownerSessionId": "sess_parent",
                "isolatedSourceCwd": "/lead-project",
            })
            .as_object()
            .unwrap()
            .clone(),
            json!({}),
        )
        .await
        .expect("source");
    let source = directory.open_handle(&source_id, &CallContext::internal("test")).await.expect("open source");
    append(&source, json!([{ "role": "user", "content": "carry me" }])).await;
    let fork = source
        .request(request(
            "thread/fork",
            json!({
                "threadId": source.id, "opId": "fork",
                "route": { "provider": "openai", "model": "destination", "effort": "high", "fast": true,
                    "effortAuto": false, "modelParameters": { "context": "wide" }, "contextTokens": 12000 },
            }),
            "fork",
        ))
        .await
        .expect("fork");
    let Reply::Value(fork) = fork else { panic!("fork must return a value") };
    let heir = ThreadId::from(fork["thread"]["id"].as_str().expect("heir id"));
    let header = rig.store.stored_header(&heir).expect("durable heir");
    assert_eq!(mixdog_store::summary::session_visibility(&header), "ordinary");
    assert!(mixdog_store::summary::is_root_lead_session(&header));
    assert_eq!(header["owner"], "cli");
    assert!(header.get("isolatedSourceCwd").is_none(), "the root Lead loads memory from its own folder: {header:?}");
    assert_eq!(header["effort"], "high");
    assert_eq!(header["fast"], true);
    assert_eq!(header["effortAuto"], false);
    assert_eq!(header["modelParameters"], json!({ "context": "wide" }));
    assert_eq!(header["contextTokens"], 12000);
    assert_eq!(*lock(&rig.inherit.asked), [("openai".into(), "destination".into(), None, Some(heir), 1)]);
}

#[tokio::test(start_paused = true)]
async fn rewind_refuses_failed_preparation_and_publishes_the_retained_users_display_id() {
    let rig = Rig::new();
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.transcript = Arc::new(crate::session::testing::RecordTranscript::new());
    let deps = Arc::new(deps);
    let directory = SessionDirectory::new(deps.clone());
    let source = start_thread(&directory).await;
    append(
        &source,
        json!([
            // A row shows the submission id its record keeps as `clientSubmissionId` (transcript_rows.rs `metadata`); a bare
            // `submissionIds` is the turn's, and a restored row of only that shows its item id, as Node's restore numbered it.
            { "role": "user", "content": "first", "meta": { "transcript": { "clientSubmissionId": "shown-first" } } },
            { "role": "user", "content": "second", "meta": { "transcript": { "clientSubmissionId": "shown-second" } } },
        ]),
    )
    .await;
    let first = source.view_items()[0].id().clone();
    assert_ne!(first.as_str(), "shown-first");
    assert_ne!(source.view_items()[1].id().as_str(), "shown-second");
    let rewind = |op| request("thread/rewind", json!({ "threadId": source.id, "opId": op, "itemId": "shown-second" }), op);
    rig.store.fail_context.store(true, SeqCst);
    assert!(source.request(rewind("failed-read")).await.is_err());
    assert_eq!(source.view_items().len(), 2);
    let Reply::Value(reply) = source.request(rewind("rewind")).await.expect("rewind") else { panic!("rewind reply") };
    assert_eq!(reply["text"], "second");
    let reset = rig.feeds.frames(source.id.as_str()).into_iter().find(|(_, method, _)| method == "thread/historyReset").expect("reset");
    assert_eq!(reset.2["fromItemId"], "shown-first");
    let restored = SessionDirectory::new(deps).open_handle(&source.id, &CallContext::internal("restored")).await.expect("reopen");
    assert_eq!(restored.view_items().iter().map(|item| item.id()).collect::<Vec<_>>(), [&first]);
}

#[tokio::test(start_paused = true)]
async fn rewind_refuses_a_commit_after_the_previewed_history_changes() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let source = start_thread(&directory).await;
    append(&source, json!([{ "role": "user", "content": "first" }])).await;
    let item = source.view_items()[0].id().clone();
    let (tx, rx) = oneshot::channel();
    source.inbox.send(Inbox::RewindRevision { tx }).await.expect("revision request");
    let preview = RewindPreview { revision: rx.await.unwrap().expect("revision"), item: item.clone(), text: "first".into() };
    assert!(source.rewind_restore(&preview, true).await.expect("restore").is_none());
    append(&source, json!([{ "role": "user", "content": "second" }])).await;
    let req = request("thread/rewind", json!({ "threadId": source.id, "opId": "stale", "itemId": item }), "stale");
    assert!(matches!(source.commit_history(req, preview.revision).await, Err(CoreError::PreconditionFailed { .. })));
    assert_eq!(source.view_items().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn thread_undo_rejects_client_supplied_internals_and_publishes_pending_undo() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;

    let missing = handle.request(request("thread/undo/preview", json!({ "threadId": handle.id, "position": "missing-id" }), "undo-preview")).await;
    assert!(matches!(missing, Err(CoreError::ItemNotFound { .. })));

    for bad_preview in [
        json!({ "threadId": handle.id, "position": "1", "paths": ["a.txt"] }),
        json!({ "threadId": handle.id, "position": "1", "checkpointId": "cp-1" }),
        json!({ "threadId": handle.id, "position": "1", "cutOrdinal": 1 }),
    ] {
        let rejected = handle.request(request("thread/undo/preview", bad_preview, "undo-bad-preview")).await;
        assert!(matches!(rejected, Err(CoreError::InvalidParams { .. })));
    }

    for bad_commit in [
        json!({ "threadId": handle.id, "position": "1", "previewToken": "t", "mode": "conversationOnly", "opId": "op-1", "paths": ["a.txt"] }),
        json!({ "threadId": handle.id, "position": "1", "previewToken": "t", "mode": "conversationOnly", "opId": "op-2", "checkpointId": "cp-1" }),
        json!({ "threadId": handle.id, "position": "1", "previewToken": "t", "mode": "conversationOnly", "opId": "op-3", "cutOrdinal": 1 }),
    ] {
        let rejected = handle.request(request("thread/undo", bad_commit, "undo-bad-commit")).await;
        assert!(matches!(rejected, Err(CoreError::InvalidParams { .. })));
    }

    let pending = mixdog_app_protocol::v2::thread::PendingUndoState {
        op_id: "op-undo-1".into(),
        position: "1".into(),
        mode: mixdog_app_protocol::v2::thread::UndoMode::ConversationOnly,
        phase: mixdog_app_protocol::v2::thread::PendingUndoPhase::Stopping,
        started_at: Some(123),
        receipt: None,
    };
    handle.set_section(mixdog_core_ports::ports::threads::Section::PendingUndo(Some(pending.clone()))).await.expect("set pending undo");
    crate::session::tests::caught_up(&handle).await;
    assert_eq!(handle.cell.view.load_full().state.pending_undo, Some(pending));
    assert!(
        rig.feeds.frames(handle.id.as_str()).iter().any(|(_, method, _)| method == "thread/pendingUndo/updated"),
        "thread/pendingUndo/updated frame emitted"
    );
}
