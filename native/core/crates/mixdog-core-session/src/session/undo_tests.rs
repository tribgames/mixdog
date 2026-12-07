//! End-to-end and crash-recovery tests for core-owned "undo to this message".

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "integration tests against real workspace files")]

use std::collections::HashMap;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_agent::agent_tool::board::JobBoard;
use mixdog_agent::agent_tool::board::JobMeta;
use mixdog_agent::agent_tool::flow::job_starter::JobStarter;
use mixdog_agent::agent_tool::flow::job_starter::StartContext;
use mixdog_agent::agent_tool::flow::seams::Admission;
use mixdog_agent::agent_tool::flow::seams::Lease;
use mixdog_agent::agent_tool::flow::seams::TaskStarts;
use mixdog_agent::agent_tool::flow::seams::TurnError;
use mixdog_agent::agent_tool::flow::seams::TurnResult;
use mixdog_agent::agent_tool::flow::seams::TurnSessions;
use mixdog_agent::agent_tool::host::CloseOptions;
use mixdog_agent::agent_tool::host::Hide;
use mixdog_agent::agent_tool::host::MemberClose;
use mixdog_agent::agent_tool::host::MemberOutcome;
use mixdog_agent::agent_tool::host::OpenSession;
use mixdog_agent::agent_tool::host::Sessions;
use mixdog_agent::env::Clock as AgentClock;
use mixdog_agent::env::Yielder;
use mixdog_app_protocol::v2::thread::PendingUndoPhase;
use mixdog_app_protocol::v2::thread::ThreadUndoPreviewResponse;
use mixdog_app_protocol::v2::thread::ThreadUndoResponse;
use mixdog_app_protocol::v2::thread::UndoAbandonReason;
use mixdog_app_protocol::v2::thread::UndoAttentionReason;
use mixdog_app_protocol::v2::thread::UndoChoiceReason;
use mixdog_app_protocol::v2::thread::UndoFileReason;
use mixdog_app_protocol::v2::thread::UndoFileState;
use mixdog_app_protocol::v2::thread::UndoMode;
use mixdog_app_protocol::v2::thread::UndoNotCoveredReason;
use mixdog_app_protocol::v2::thread::UndoNotCoveredScope;
use mixdog_app_protocol::v2::thread::UndoNotCoveredScopeKind;
use mixdog_app_protocol::v2::thread::UndoOutcome;
use mixdog_app_protocol::v2::thread::UndoWorkKind;
use mixdog_core_api::ConnectionSink;
use mixdog_core_api::CoreError;
use mixdog_core_api::Reply;
use mixdog_core_api::ThreadDirectory;
use mixdog_core_api::ThreadHandle;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::domain::common::EventSource;
use mixdog_core_api::domain::process::ProcessError;
use mixdog_core_api::domain::process::ProcessEvent;
use mixdog_core_api::domain::process::ProcessInfo;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::domain::process::PtySize;
use mixdog_core_api::domain::process::SpawnRequest;
use mixdog_core_api::domain::process::SpawnedProcess;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::ItemId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::turn_review::CallChange;
use mixdog_core_api::turn_review::ReviewContent;
use mixdog_core_api::work_provenance::WorkProvenance;
use mixdog_core_review::turn_review::testing::test_review;
use mixdog_protocol::ProcessHandle;
use mixdog_protocol::ThreadItem;
use mixdog_rt::CancellationToken;
use mixdog_store::work_provenance::WorkProvenanceStore;
use mixdog_tools::exec::ExecConfig;
use mixdog_tools::exec::ExecRuntime;
use mixdog_tools::exec::FixedShell;
use mixdog_tools::exec::IoLanes;
use mixdog_tools::exec::OsPromptElevation;
use mixdog_tools::exec::ScriptSyntax;
use mixdog_tools::exec::ShellControl;
use mixdog_tools::exec::WakeHub;
use serde_json::json;
use tokio::sync::oneshot;

use super::Clock as SessionClock;
use super::ItemCommit;
use super::SessionDirectory;
use super::SessionHandle;
use super::seams::RunOutcome;
use super::seams::ThreadStore;
use super::testing::Rig;
use super::testing::Script;
use super::tests::caught_up;
use super::tests::idle;
use super::tests::request;
use super::tests::rows;
use super::tests::settled_idle;
use super::undo::UNDO_PENDING_CODE;
use super::undo::UndoCrashPoint;
use super::undo::arm_undo_crash;
use super::undo::clear_undo_crash;
use super::undo_work::UndoWorkController;

fn plain_path(p: &std::path::Path) -> String {
    let raw = p.to_string_lossy().into_owned();
    #[cfg(windows)]
    {
        raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_owned()
    }
    #[cfg(not(windows))]
    {
        raw
    }
}

struct FileOp {
    rel: String,
    after: Option<String>,
}

struct UndoTestEnv {
    rig: Rig,
    _root: tempfile::TempDir,
    ws: PathBuf,
    ws_text: String,
    review_dir: PathBuf,
    directory: Arc<SessionDirectory>,
    turn_edits: Arc<Mutex<HashMap<String, Vec<FileOp>>>>,
}

impl UndoTestEnv {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("tempdir");
        let base = PathBuf::from(plain_path(&root.path().canonicalize().expect("canonicalize")));
        let ws = base.join("ws");
        let review_dir = base.join("turn-review");
        std::fs::create_dir_all(&ws).expect("ws dir");
        std::fs::create_dir_all(&review_dir).expect("review dir");
        let ws_text = plain_path(&ws);

        let rig = Rig::new();
        let turn_edits: Arc<Mutex<HashMap<String, Vec<FileOp>>>> = Arc::new(Mutex::new(HashMap::new()));
        let script = Self::make_script(ws.clone(), ws_text.clone(), turn_edits.clone());
        *rig.runs.script.lock().unwrap() = script;

        let directory = Self::build_directory(&rig, &review_dir);
        Self { rig, _root: root, ws, ws_text, review_dir, directory, turn_edits }
    }

    fn make_script(ws: PathBuf, ws_text: String, turn_edits: Arc<Mutex<HashMap<String, Vec<FileOp>>>>) -> Script {
        Arc::new(move |run| {
            let ws = ws.clone();
            let ws_text = ws_text.clone();
            let turn_edits = turn_edits.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let text = match &run.input.prompt {
                    mixdog_protocol::PromptContent::Text(t) => t.clone(),
                    mixdog_protocol::PromptContent::Parts(_) => String::new(),
                };
                run.review.start(&ws_text);
                let _ = run.review.ready().await;

                let ops = turn_edits.lock().unwrap().remove(&text).unwrap_or_default();
                let mut changes = Vec::new();
                for op in ops {
                    let full = ws.join(&op.rel);
                    let before_mode = std::fs::metadata(&full).ok().map(|m| {
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            m.permissions().mode() & 0o777
                        }
                        #[cfg(windows)]
                        {
                            if m.permissions().readonly() { 0o444 } else { 0o644 }
                        }
                    });
                    let before = std::fs::read(&full).ok().map_or(ReviewContent::Absent, ReviewContent::bytes);
                    match &op.after {
                        Some(content) => {
                            if let Some(parent) = full.parent() {
                                std::fs::create_dir_all(parent).unwrap();
                            }
                            std::fs::write(&full, content).unwrap();
                        }
                        None => {
                            let _ = std::fs::remove_file(&full);
                        }
                    }
                    let after_mode = op.after.as_ref().map(|_| 0o644);
                    let after = op.after.as_ref().map_or(ReviewContent::Absent, |s| ReviewContent::bytes(s.as_bytes().to_vec()));
                    changes.push((
                        CallChange { path: plain_path(&full), new_path: None, before, after },
                        mixdog_core_api::turn_review::CallChangeModes { before_mode, after_mode, created_dirs: Vec::new() },
                    ));
                }
                if !changes.is_empty() {
                    run.review.api().record_tool_changes_with_modes(run.thread.as_str(), &ws_text, changes).await;
                }

                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from(format!("a-{}", run.turn)),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body: json!({ "text": format!("re: {text}") }),
                        prompt: None,
                    })
                    .await
                    .expect("commit");
                RunOutcome::Completed(Default::default())
            })
        })
    }

    fn build_directory(rig: &Rig, review_dir: &std::path::Path) -> Arc<SessionDirectory> {
        let mut parts = rig.deps_parts(rig.store.clone());
        parts.turn_review = Arc::new(test_review(review_dir));
        Arc::new(SessionDirectory::new(Arc::new(parts)))
    }

    fn build_directory_named_devices(rig: &Rig, review_dir: &std::path::Path, real_feeds: bool) -> Arc<SessionDirectory> {
        let mut parts = rig.deps_parts(rig.store.clone());
        parts.turn_review = Arc::new(test_review(review_dir));
        parts.devices = Arc::new(super::testing::NamedDevices);
        if real_feeds {
            parts.feeds =
                Arc::new(super::store::CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
        }
        Arc::new(SessionDirectory::new(Arc::new(parts)))
    }

    fn new_with_named_devices() -> Self {
        let mut env = Self::new();
        env.directory = Self::build_directory_named_devices(&env.rig, &env.review_dir, false);
        env
    }

    fn new_with_named_devices_and_real_feeds() -> Self {
        let mut env = Self::new();
        env.directory = Self::build_directory_named_devices(&env.rig, &env.review_dir, true);
        env
    }

    fn request_from(conn: ConnectionId, method: &'static str, params: serde_json::Value, op: &str) -> CoreRequest {
        CoreRequest {
            method: Method(method),
            params,
            op: Some(mixdog_core_api::ids::OpId::from(op)),
            ctx: CallContext::connection(conn, mixdog_protocol::Origin::Local, mixdog_rt::CancellationToken::new()),
        }
    }

    async fn execute_from(
        &self,
        handle: &SessionHandle,
        conn: ConnectionId,
        position: &str,
        token: &str,
        mode: UndoMode,
        op_id: &str,
    ) -> Result<ThreadUndoResponse, CoreError> {
        let reply = handle
            .request(Self::request_from(
                conn,
                "thread/undo",
                json!({
                    "threadId": handle.id,
                    "position": position,
                    "previewToken": token,
                    "mode": mode,
                    "opId": op_id,
                }),
                op_id,
            ))
            .await?;
        let Reply::Value(val) = reply else { panic!("thread/undo returns value") };
        Ok(serde_json::from_value(val).expect("ThreadUndoResponse"))
    }

    async fn execute_tokenless_from(&self, handle: &SessionHandle, conn: ConnectionId, op_id: &str) -> Result<ThreadUndoResponse, CoreError> {
        let reply = handle.request(Self::request_from(conn, "thread/undo", json!({ "threadId": handle.id, "opId": op_id }), op_id)).await?;
        let Reply::Value(val) = reply else { panic!("thread/undo returns value") };
        Ok(serde_json::from_value(val).expect("ThreadUndoResponse"))
    }

    async fn abandon(&self, handle: &SessionHandle, op_id: &str) -> Result<ThreadUndoResponse, CoreError> {
        let reply = handle.request(request("thread/undo/abandon", json!({ "threadId": handle.id, "opId": op_id }), op_id)).await?;
        let Reply::Value(val) = reply else { panic!("thread/undo/abandon returns value") };
        Ok(serde_json::from_value(val).expect("ThreadUndoResponse"))
    }

    async fn restart_and_reopen_with_named_devices(&mut self, thread_id: &ThreadId) -> Arc<SessionHandle> {
        self.directory.shutdown().await;
        self.directory = Self::build_directory_named_devices(&self.rig, &self.review_dir, false);
        let handle = self.directory.open_handle(thread_id, &CallContext::internal("restart")).await.expect("reopen handle");
        let resume = request("thread/resume", json!({ "threadId": thread_id, "window": { "lastItems": 50 } }), "op-resume-restart");
        let Reply::Subscribe(_) = handle.request(resume).await.expect("thread/resume") else {
            panic!("thread/resume subscribes");
        };
        handle
    }

    fn write_ws(&self, rel: &str, text: &str) {
        let full = self.ws.join(rel);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(full, text).unwrap();
    }

    fn read_ws(&self, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.ws.join(rel)).ok()
    }

    fn plan_edits(&self, prompt: &str, ops: Vec<(&str, Option<&str>)>) {
        let mapped = ops.into_iter().map(|(rel, after)| FileOp { rel: rel.to_owned(), after: after.map(str::to_owned) }).collect();
        self.turn_edits.lock().unwrap().insert(prompt.to_owned(), mapped);
    }

    async fn start_thread(&self) -> Arc<SessionHandle> {
        let reply = self
            .directory
            .request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": self.ws_text }), "op-start"))
            .await
            .expect("thread/start");
        let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
        let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
        let handle = self.directory.handle(&id).expect("loaded");
        let patch = CoreRequest {
            method: Method("thread/header/patch"),
            params: json!({ "threadId": id, "set": { "cwd": self.ws_text }, "unset": [] }),
            op: None,
            ctx: CallContext::internal("test"),
        };
        handle.request(patch).await.expect("patch cwd");
        caught_up(&handle).await;
        handle
    }

    async fn run_turn(&self, handle: &SessionHandle, prompt: &str, submission_id: &str) -> String {
        let req = request(
            "turn/start",
            json!({
                "threadId": handle.id,
                "opId": format!("op-{submission_id}"),
                "input": { "prompt": prompt, "options": { "clientSubmissionId": submission_id } }
            }),
            &format!("op-{submission_id}"),
        );
        handle.request(req).await.expect("turn/start");
        // Settled, not merely without a run: a start sent while the turn still settles is queued.
        wait_until(|| settled_idle(handle)).await;
        caught_up(handle).await;
        // Wait until turn review has finished sealing so the checkpoint record is durable on disk.
        let _ = handle.deps.turn_review.complete_turn(handle.id.as_str(), None).await;
        submission_id.to_owned()
    }

    async fn preview(&self, handle: &SessionHandle, position: &str) -> ThreadUndoPreviewResponse {
        let Reply::Value(val) = handle
            .request(request("thread/undo/preview", json!({ "threadId": handle.id, "position": position }), "op-preview"))
            .await
            .expect("thread/undo/preview")
        else {
            panic!("preview returns value");
        };
        serde_json::from_value(val).expect("ThreadUndoPreviewResponse")
    }

    async fn execute(&self, handle: &SessionHandle, position: &str, token: &str, mode: UndoMode, op_id: &str) -> Result<ThreadUndoResponse, CoreError> {
        self.execute_with_force(handle, position, token, mode, op_id, false, &[]).await
    }

    async fn execute_with_force(
        &self,
        handle: &SessionHandle,
        position: &str,
        token: &str,
        mode: UndoMode,
        op_id: &str,
        force_all_modified: bool,
        force_paths: &[&str],
    ) -> Result<ThreadUndoResponse, CoreError> {
        let mut params = json!({
            "threadId": handle.id,
            "position": position,
            "previewToken": token,
            "mode": mode,
            "opId": op_id,
        });
        if force_all_modified {
            params.as_object_mut().unwrap().insert("forceAllModified".into(), json!(true));
        }
        if !force_paths.is_empty() {
            params.as_object_mut().unwrap().insert("forcePaths".into(), json!(force_paths));
        }
        let reply = handle.request(request("thread/undo", params, op_id)).await?;
        let Reply::Value(val) = reply else { panic!("thread/undo returns value") };
        Ok(serde_json::from_value(val).expect("ThreadUndoResponse"))
    }

    /// Simulates a hard process crash + fresh daemon restart over the same store and turn-review dir.
    async fn restart_and_reopen(&mut self, thread_id: &ThreadId) -> Arc<SessionHandle> {
        self.directory.shutdown().await;
        self.directory = Self::build_directory(&self.rig, &self.review_dir);
        let handle = self.directory.open_handle(thread_id, &CallContext::internal("restart")).await.expect("reopen handle");
        let resume = request("thread/resume", json!({ "threadId": thread_id, "window": { "lastItems": 50 } }), "op-resume-restart");
        let Reply::Subscribe(_) = handle.request(resume).await.expect("thread/resume") else {
            panic!("thread/resume subscribes");
        };
        handle
    }

    fn undo_ops_entries(&self) -> usize {
        let dir = self.review_dir.join("turn-snapshots").join("undo-ops");
        match std::fs::read_dir(dir) {
            Ok(rd) => rd.filter_map(Result::ok).count(),
            Err(_) => 0,
        }
    }
}

async fn wait_until(mut cond: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !cond() {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for condition");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn user_position_at(handle: &SessionHandle, idx: usize) -> String {
    handle
        .cell
        .view
        .load_full()
        .items
        .iter()
        .filter_map(|item| match item.as_ref() {
            ThreadItem::UserMessage { id, .. } => Some(id.as_str().to_owned()),
            _ => None,
        })
        .nth(idx)
        .expect("user message at index")
}

// ── 1. Happy path: ConversationOnly + idempotent receipt + legacy thread/rewind ──

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_conversation_only_happy_path_receipt_and_legacy_rewind() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;

    env.plan_edits("turn one", vec![("a.txt", Some("v1\n"))]);
    let sub1 = env.run_turn(&handle, "turn one", "sub-1").await;

    env.plan_edits("turn two", vec![("a.txt", Some("v2\n")), ("b.txt", Some("extra\n"))]);
    let sub2 = env.run_turn(&handle, "turn two", "sub-2").await;
    assert_eq!(rows(&handle).len(), 4);
    assert_eq!(env.read_ws("a.txt").as_deref(), Some("v2\n"));
    assert_eq!(env.read_ws("b.txt").as_deref(), Some("extra\n"));

    let preview = env.preview(&handle, &sub2).await;
    assert_eq!(preview.removed_turns, 1);
    assert_eq!(preview.removed_messages, 2);
    assert!(preview.choices.iter().any(|c| c.mode == UndoMode::ConversationOnly && c.available));
    assert!(preview.choices.iter().any(|c| c.mode == UndoMode::ConversationAndFiles && c.available));

    let resp = env.execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationOnly, "op-undo-conv").await.expect("undo");
    assert_eq!(resp.outcome, UndoOutcome::Committed);
    assert_eq!(resp.removed_turns, 1);
    assert_eq!(resp.removed_messages, 2);
    assert_eq!(resp.reverted_files, 0, "conversationOnly reverts 0 files");
    let cut_pos = resp.cut_position.as_ref().expect("cutPosition present on committed undo");
    assert!(cut_pos.after_item_id.is_some(), "cutPosition names item before cut");
    assert!(cut_pos.after_turn_id.is_some(), "cutPosition names turn before cut");
    let offer = resp.restored_prompt.as_ref().expect("restored prompt");
    assert_eq!(offer.text, "turn two");
    assert_eq!(offer.op_id.as_str(), "op-undo-conv");
    assert!(!offer.device.is_empty(), "confirming device recorded on restoredPrompt");

    // Conversation cut, files untouched.
    assert_eq!(rows(&handle), vec![("user", "turn one".into()), ("assistant", "re: turn one".into())]);
    assert_eq!(env.read_ws("a.txt").as_deref(), Some("v2\n"));
    assert_eq!(env.read_ws("b.txt").as_deref(), Some("extra\n"));

    // Durable receipt is carried in thread state and replay with the same opId returns it idempotently.
    let pending = handle.cell.view.load_full().state.pending_undo.clone().expect("settled receipt carried");
    assert_eq!(pending.op_id.as_str(), "op-undo-conv");
    assert_eq!(pending.receipt.as_ref(), Some(&resp));

    let replay = env.execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationOnly, "op-undo-conv").await.expect("replay");
    assert_eq!(replay, resp);

    // Starting a new turn clears the settled receipt and succeeds.
    env.run_turn(&handle, "turn three", "sub-3").await;
    assert!(handle.cell.view.load_full().state.pending_undo.is_none());
    assert_eq!(rows(&handle).len(), 4);

    // Legacy `thread/rewind` continues to work on the same thread.
    let target_iid = user_position_at(&handle, 1);
    let Reply::Value(rewound) = handle
        .request(request("thread/rewind", json!({ "threadId": handle.id, "opId": "op-legacy-rw", "itemId": target_iid }), "op-legacy-rw"))
        .await
        .expect("legacy thread/rewind")
    else {
        panic!("rewind returns value");
    };
    assert_eq!(rewound["text"], "turn three");
    assert_eq!(rows(&handle), vec![("user", "turn one".into()), ("assistant", "re: turn one".into())]);
    let _ = sub1;
}

// ── 2. Happy path: ConversationAndFiles across multiple turns ────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_conversation_and_files_happy_path_reverts_files_and_reclaims() {
    let mut env = UndoTestEnv::new();
    let handle = env.start_thread().await;

    env.plan_edits("first", vec![("a.txt", Some("from-turn-1\n"))]);
    env.run_turn(&handle, "first", "sub-1").await;

    env.plan_edits("second", vec![("a.txt", Some("from-turn-2\n")), ("b.txt", Some("created-in-2\n"))]);
    let sub2 = env.run_turn(&handle, "second", "sub-2").await;

    env.plan_edits("third", vec![("a.txt", Some("from-turn-3\n")), ("c.txt", Some("created-in-3\n"))]);
    env.run_turn(&handle, "third", "sub-3").await;

    let preview = env.preview(&handle, &sub2).await;
    assert_eq!(preview.removed_turns, 2);
    assert_eq!(preview.removed_messages, 4);
    assert!(preview.choices.iter().any(|c| c.mode == UndoMode::ConversationAndFiles && c.available));
    assert!(preview.turns.iter().flat_map(|t| &t.files).all(|f| f.state == UndoFileState::Revertable));

    let resp = env.execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-undo-files").await.expect("undo");
    assert_eq!(resp.outcome, UndoOutcome::Committed);
    assert_eq!(resp.removed_turns, 2);
    assert_eq!(resp.reverted_files, 3, "a.txt, b.txt, c.txt reverted across 2 turns");
    let cut_pos = resp.cut_position.as_ref().expect("cutPosition on committed file undo");
    assert!(cut_pos.after_item_id.is_some());
    assert!(cut_pos.after_turn_id.is_some());
    assert_eq!(resp.restored_prompt.as_ref().map(|p| p.text.as_str()), Some("second"));

    // Both turns 3 and 2 reverted newest-first: a.txt back to turn 1, b.txt and c.txt removed.
    assert_eq!(env.read_ws("a.txt").as_deref(), Some("from-turn-1\n"));
    assert_eq!(env.read_ws("b.txt"), None);
    assert_eq!(env.read_ws("c.txt"), None);
    assert_eq!(rows(&handle), vec![("user", "first".into()), ("assistant", "re: first".into())]);
    assert_eq!(env.undo_ops_entries(), 0, "operation-owned manifest storage reclaimed after commit");

    // Reverted file count and cutPosition survive daemon restart on the durable receipt.
    let thread_id = handle.id.clone();
    drop(handle);
    let reopened = env.restart_and_reopen(&thread_id).await;
    let pending = reopened.cell.view.load_full().state.pending_undo.clone().expect("durable receipt survives reload");
    let durable_receipt = pending.receipt.as_ref().expect("receipt");
    assert_eq!(durable_receipt.reverted_files, 3);
    assert_eq!(durable_receipt.cut_position.as_ref(), Some(cut_pos));
}

// ── 3. User-edited file refusal (at preview and after preview) ───────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_refuses_user_edited_file_without_overwriting_bytes() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;

    env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;

    env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    // Case A: preview succeeds while clean, then user edits disk BEFORE execute.
    let clean_preview = env.preview(&handle, &sub2).await;
    assert!(clean_preview.choices.iter().any(|c| c.mode == UndoMode::ConversationAndFiles && c.available));

    env.write_ws("a.txt", "user-edited-after-preview\n");
    let resp = env
        .execute(&handle, &clean_preview.position, &clean_preview.preview_token, UndoMode::ConversationAndFiles, "op-undo-late-edit")
        .await
        .expect("undo returns Abandoned");
    assert!(
        matches!(
            &resp.outcome,
            UndoOutcome::Abandoned { reason: UndoAbandonReason::FileChanged, detail: Some(d), paths, refusals }
                if !d.is_empty()
                    && paths.iter().any(|p| p == "a.txt")
                    && refusals.iter().any(|r| r.reason == UndoFileReason::ChangedByUser && r.paths.iter().any(|p| p == "a.txt"))
        ),
        "expected Abandoned(FileChanged) with a.txt and ChangedByUser refusal, got {resp:?}"
    );
    assert_eq!(env.read_ws("a.txt").as_deref(), Some("user-edited-after-preview\n"), "user bytes must never be overwritten");
    assert_eq!(rows(&handle).len(), 4, "conversation must remain uncut on refusal");
    assert!(handle.cell.view.load_full().state.pending_undo.is_none(), "pre-claim refusal must not create pendingUndo");

    // Case B: preview after user edit marks the file NotRevertable(ChangedByUser) and choice unavailable.
    let dirty_preview = env.preview(&handle, &sub2).await;
    let files_choice = dirty_preview.choices.iter().find(|c| c.mode == UndoMode::ConversationAndFiles).expect("files choice");
    assert!(!files_choice.available);
    assert!(files_choice.reasons.contains(&UndoChoiceReason::SomeFilesNotRevertable));
    assert!(dirty_preview.choices.iter().any(|c| c.mode == UndoMode::ConversationOnly && c.available));
    let file_entry = dirty_preview.turns.iter().flat_map(|t| &t.files).find(|f| f.path == "a.txt").expect("a.txt entry");
    assert_eq!(file_entry.state, UndoFileState::NotRevertable);
    assert_eq!(file_entry.reason, Some(UndoFileReason::ChangedByUser));

    let resp_b = env
        .execute(&handle, &dirty_preview.position, &dirty_preview.preview_token, UndoMode::ConversationAndFiles, "op-undo-dirty-preview")
        .await
        .expect("undo returns Abandoned");
    assert!(matches!(resp_b.outcome, UndoOutcome::Abandoned { .. }));
    assert_eq!(env.read_ws("a.txt").as_deref(), Some("user-edited-after-preview\n"));
    assert_eq!(rows(&handle).len(), 4);
}

// ── 4. scopeChanged refusal when conversation or change records move ─────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_refuses_scope_changed_when_conversation_or_review_changes() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;

    env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;

    env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    // 4a. Conversation grows after preview.
    let stale_conv_preview = env.preview(&handle, &sub2).await;
    env.plan_edits("t3", vec![("c.txt", Some("v3\n"))]);
    env.run_turn(&handle, "t3", "sub-3").await;

    let resp = env
        .execute(&handle, &stale_conv_preview.position, &stale_conv_preview.preview_token, UndoMode::ConversationOnly, "op-stale-conv")
        .await
        .expect("scopeChanged");
    assert_eq!(resp.outcome, UndoOutcome::ScopeChanged);
    assert_eq!(rows(&handle).len(), 6);
    assert!(handle.cell.view.load_full().state.pending_undo.is_none());

    // 4b. Turn-review record changes after preview (single-file card revert bumps revision/state).
    let fresh_preview = env.preview(&handle, "sub-3").await;
    let _ = handle.deps.turn_review.revert_turn_review_file(&env.ws_text, handle.id.as_str(), "c.txt", "sub-3").await.expect("revert single file");
    let resp_review = env
        .execute(&handle, &fresh_preview.position, &fresh_preview.preview_token, UndoMode::ConversationAndFiles, "op-stale-review")
        .await
        .expect("scopeChanged on review change");
    assert_eq!(resp_review.outcome, UndoOutcome::ScopeChanged);
    assert_eq!(rows(&handle).len(), 6);
}

// ── 5. Work still running at execute + pendingUndo mutation gating ───────────

struct TestClock(AtomicI64);
impl SessionClock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
    fn until_ms(&self, _ms: i64) -> Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        Box::pin(std::future::pending())
    }
}
impl AgentClock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct DummySyntax;
#[async_trait]
impl ScriptSyntax for DummySyntax {
    async fn compiles_as_commonjs(&self, _thread: &ThreadId, _script: &str) -> Result<bool, mixdog_core_api::domain::ext::ExtError> {
        Ok(false)
    }
}

struct NoopStrips;
impl mixdog_spawn::tasks::TaskPublisher for NoopStrips {
    fn thread_updated(&self, _: &str, _: &mixdog_spawn::tasks::ShellJobsState) {}
    fn host_updated(&self, _: &mixdog_spawn::tasks::HostShellJobs) {}
    fn schedule_expiry(&self, _: u64) {}
}

struct NoopProcesses;
#[async_trait]
impl ProcessManager for NoopProcesses {
    async fn spawn(&self, _: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
        Err(ProcessError::UnknownHandle)
    }
    fn subscribe_holding(&self, _: &ProcessHandle, _: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        Err(ProcessError::UnknownHandle)
    }
    fn subscribe(&self, _: &ProcessHandle, _: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        Err(ProcessError::UnknownHandle)
    }
    async fn write_stdin(&self, _: &ProcessHandle, _: Vec<u8>) -> Result<(), ProcessError> {
        Ok(())
    }
    fn close_stdin(&self, _: &ProcessHandle) -> Result<(), ProcessError> {
        Ok(())
    }
    fn resize_pty(&self, _: &ProcessHandle, _: PtySize) -> Result<(), ProcessError> {
        Ok(())
    }
    fn kill(&self, _: &ProcessHandle) -> Result<(), ProcessError> {
        Ok(())
    }
    fn list(&self) -> Vec<ProcessInfo> {
        Vec::new()
    }
}

#[derive(Default)]
struct NoopSessions;
#[async_trait]
impl Sessions for NoopSessions {
    async fn rehydrate_agent_sessions(&self) -> bool {
        true
    }
    async fn read_session_handoff(&self, _: &str) -> Option<String> {
        None
    }
    fn redact_text(&self, _: &str, text: String) -> String {
        text
    }
    async fn close_session(&self, _: &str, _: &str, _: CloseOptions) -> bool {
        true
    }
    async fn close_turn(&self, _: &str, _: &str, _: &str) -> bool {
        true
    }
    async fn try_close_session(&self, _: &str, _: &str, _: CloseOptions) -> Result<bool, String> {
        Ok(true)
    }
    async fn try_close_covered(&self, _: &str, _: &str, _: CloseOptions) -> Result<bool, String> {
        Ok(true)
    }
    async fn cancel_tree(&self, root: &str) -> Result<(Vec<String>, Box<dyn Send>), String> {
        Ok((vec![root.to_owned()], Box::new(())))
    }
    async fn close_member(&self, _: &str, _: &str, _: CloseOptions, _: MemberClose) -> Result<MemberOutcome, String> {
        Ok(MemberOutcome::Closed)
    }
    async fn descendant_session_ids(&self, _: &str) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    fn hold_publication(&self, _: &[String]) -> Box<dyn Send> {
        Box::new(())
    }
    async fn publish_held(&self, _: Box<dyn Send>) {}
    fn begin_cancellation(&self, _: &[String]) -> Box<dyn Send> {
        Box::new(())
    }
    async fn hide_sessions(&self, _: &[Hide]) -> Vec<mixdog_tools::orch::agent::HideFailed> {
        Vec::new()
    }
    async fn is_hidden(&self, _: &str) -> bool {
        false
    }
    async fn session_gone(&self, _: &str) -> bool {
        false
    }
    fn turn_in_flight(&self, _: &str) -> bool {
        false
    }
    async fn park_session(&self, _: &str) -> bool {
        false
    }
    async fn open_sessions(&self) -> Vec<OpenSession> {
        Vec::new()
    }
    async fn reveal_session(&self, _: &str) {}
    fn clear_statusline_route(&self, _: &str) {}
}

struct NoopTurnSessions;
#[async_trait]
impl TurnSessions for NoopTurnSessions {
    fn take_stopped_shell_jobs(&self, _: &str) -> mixdog_agent::agent_tool::flow::seams::StoppedShellJobs {
        Default::default()
    }
    async fn message_count(&self, _: &str) -> usize {
        0
    }
    async fn assistant_texts(&self, _: &str, _: usize) -> Vec<mixdog_agent::agent_tool::flow::seams::AssistantText> {
        Vec::new()
    }
    fn carry_marks(&self, _: &str, _: &str) {}
    fn redact_text(&self, _: &str, text: &str) -> String {
        text.to_owned()
    }
    fn not_done_report(&self, _: &str) -> String {
        String::new()
    }
    async fn run_turn(&self, _: mixdog_agent::agent_tool::flow::seams::TurnRequest) -> Result<TurnResult, TurnError> {
        Ok(TurnResult::default())
    }
    fn unload_runtime(&self, _: &str, _: &str) {}
    fn running_tasks(&self, _: &str) -> Vec<mixdog_agent::agent_tool::flow::seams::RunningTask> {
        Vec::new()
    }
}

struct NoopYielder;
#[async_trait]
impl Yielder for NoopYielder {
    async fn run_yielded(&self, task: futures::future::BoxFuture<'_, bool>, _: Option<&mixdog_agent::cancel::Cancel>) -> Result<(), String> {
        let _ = task.await;
        Ok(())
    }
}

struct DummyLease;
#[async_trait]
impl Lease for DummyLease {
    fn yielder(&self) -> Arc<dyn Yielder> {
        Arc::new(NoopYielder)
    }
    async fn release(self: Box<Self>) {}
}

struct ImmediateAdmission;
#[async_trait]
impl Admission for ImmediateAdmission {
    async fn acquire(&self, _: &str, _: Option<&str>, _: &mixdog_agent::cancel::Cancel) -> Result<Box<dyn Lease>, String> {
        Ok(Box::new(DummyLease))
    }
}
struct NoopStarts;
impl TaskStarts for NoopStarts {
    fn record(&self, _: &str, _: &str) {}
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_stops_running_turn_and_background_work_and_waits_for_real_exit() {
    let env = UndoTestEnv::new();
    let tokens = mixdog_rt::testing::tokens();
    let provenance = WorkProvenanceStore::in_memory();
    env.directory.set_provenance(provenance.clone());

    let clock = Arc::new(TestClock(AtomicI64::new(1_700_000_000_000)));
    let board = JobBoard::new(clock.clone(), Some(env.directory.clone()), None);
    board.set_provenance(provenance.clone());
    let starter =
        JobStarter::new(board.clone(), Arc::new(NoopSessions), Arc::new(NoopTurnSessions), Arc::new(ImmediateAdmission), Arc::new(NoopStarts), Arc::new(|| {}));
    let exec = ExecRuntime::new(ExecConfig {
        tasks: Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(NoopStrips), || 1_700_000_000_000)),
        lanes: IoLanes {
            interactive: tokens.interactive_io,
            durability: tokens.durability_io,
            maintenance: tokens.maintenance_io,
            spawn: tokens.spawn_io,
            pty: tokens.pty_io,
        },
        spill_dir: env._root.path().join("spill"),
        data_dir: Some(env._root.path().join("exec-data")),
        skill_launcher_dir: None,
        notifier: Some(env.directory.clone()),
        survivors: None,
        wake: WakeHub::new(),
        policy: Arc::new(mixdog_tools::policy::exec::NodeCommandPolicy),
        elevation: Arc::new(OsPromptElevation),
        oem: None,
        skill_runtime: None,
        shell: Arc::new(FixedShell("/bin/sh".into())),
        script_syntax: Arc::new(DummySyntax),
        windows: false,
        powershell: false,
        warm_standby: false,
        now_ms: Arc::new(|| 1_700_000_000_000),
    });
    let shells = Arc::new(ShellControl::new(exec, Arc::new(NoopProcesses)));
    let controller = Arc::new(UndoWorkController::new(provenance.clone(), env.directory.clone(), board.clone(), shells, clock));
    env.directory.set_undo_work(controller);

    let handle = env.start_thread().await;
    env.run_turn(&handle, "t1", "sub-1").await;

    // Script turn 2 to stay running until aborted, while holding a background agent job.
    let (turn_started_tx, turn_started_rx) = oneshot::channel::<String>();
    let turn_started_tx = Arc::new(Mutex::new(Some(turn_started_tx)));
    let turn_aborted = Arc::new(AtomicBool::new(false));
    let turn_aborted_run = turn_aborted.clone();
    *env.rig.runs.script.lock().unwrap() = Arc::new(move |run| {
        let turn_started_tx = turn_started_tx.clone();
        let turn_aborted_run = turn_aborted_run.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            if let Some(tx) = turn_started_tx.lock().unwrap().take() {
                let _ = tx.send(run.turn.as_str().to_owned());
            }
            run.cancel.cancelled().await;
            turn_aborted_run.store(true, Ordering::SeqCst);
            RunOutcome::Interrupted
        })
    });

    handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-sub-2", "input": { "prompt": "t2-running", "options": { "clientSubmissionId": "sub-2" } } }),
            "op-sub-2",
        ))
        .await
        .expect("start running turn");
    let running_turn_id = mixdog_rt::time::timeout(Duration::from_secs(5), turn_started_rx).await.expect("turn 2 started").unwrap();

    // Launch a background agent job owned by turn 2 that waits on an explicit release gate after seeing cancel.
    let (job_started_tx, job_started_rx) = oneshot::channel::<()>();
    let (job_cancel_seen_tx, job_cancel_seen_rx) = oneshot::channel::<()>();
    let (job_allow_exit_tx, job_allow_exit_rx) = oneshot::channel::<()>();
    let job_exited = Arc::new(AtomicBool::new(false));
    let job_exited_flag = job_exited.clone();
    let job = starter
        .start_job_admitted(
            "spawn",
            JobMeta { tag: Some("bg-worker".into()), session_id: Some("worker-bg".into()), ..JobMeta::default() },
            StartContext {
                caller_session_id: Some(handle.id.as_str().to_owned()),
                owner_session_id: Some(handle.id.as_str().to_owned()),
                tool_call_id: Some("call-bg-1".into()),
                turn_id: Some(running_turn_id.clone()),
                owns_worker_session: true,
                ..StartContext::default()
            },
            move |job, _notify| async move {
                let _ = job_started_tx.send(());
                let cancel = job.cancel().unwrap();
                cancel.cancelled().await;
                let _ = job_cancel_seen_tx.send(());
                let _ = job_allow_exit_rx.await;
                job_exited_flag.store(true, Ordering::SeqCst);
                Ok(None)
            },
        )
        .await
        .expect("bg job admitted");
    let job_id = job.task_id().to_owned();
    mixdog_rt::time::timeout(Duration::from_secs(5), job_started_rx).await.expect("bg job started").unwrap();

    // Preview while turn 2 and its background job are running.
    let preview = env.preview(&handle, "sub-2").await;
    assert_eq!(preview.stopped_work.running_turn.as_ref().map(|r| r.id.as_str()), Some(running_turn_id.as_str()));
    assert!(preview.stopped_work.agent_tasks.iter().any(|t| t.id == job_id));

    // Spawn execute concurrently: it must abort the turn, cancel the bg job, and WAIT until job_allow_exit_tx fires.
    let exec_handle = handle.clone();
    let exec_pos = preview.position.clone();
    let exec_tok = preview.preview_token.clone();
    let exec_task = tokio::spawn(async move {
        let reply = exec_handle
            .request(request(
                "thread/undo",
                json!({
                    "threadId": exec_handle.id,
                    "position": exec_pos,
                    "previewToken": exec_tok,
                    "mode": "conversationOnly",
                    "opId": "op-undo-running",
                }),
                "op-undo-running",
            ))
            .await?;
        let Reply::Value(v) = reply else { panic!("value") };
        Ok::<ThreadUndoResponse, CoreError>(serde_json::from_value(v).expect("resp"))
    });

    // Wait until the bg job has observed cancel; undo must still be blocked awaiting real exit.
    mixdog_rt::time::timeout(Duration::from_secs(5), job_cancel_seen_rx).await.expect("job saw cancel").unwrap();
    assert!(!exec_task.is_finished(), "undo must NOT commit before the background job actually exits");

    // While undo is mid-flight, new turns / rewind / clear must be refused with `undoPending`.
    let blocked_turn = handle
        .request(request("turn/start", json!({ "threadId": handle.id, "opId": "op-blocked-turn", "input": { "prompt": "blocked" } }), "op-blocked-turn"))
        .await;
    assert!(matches!(blocked_turn, Err(CoreError::DomainError { ref code, .. }) if code.as_deref() == Some(UNDO_PENDING_CODE)), "got {blocked_turn:?}");

    let blocked_clear = handle.request(request("thread/clear", json!({ "threadId": handle.id, "opId": "op-blocked-clear" }), "op-blocked-clear")).await;
    assert!(matches!(blocked_clear, Err(CoreError::DomainError { ref code, .. }) if code.as_deref() == Some(UNDO_PENDING_CODE)), "got {blocked_clear:?}");

    // Now release the background job exit; undo should complete and commit!
    let _ = job_allow_exit_tx.send(());
    let resp = mixdog_rt::time::timeout(Duration::from_secs(10), exec_task).await.expect("undo finished").unwrap().expect("undo ok");
    assert_eq!(resp.outcome, UndoOutcome::Committed);
    assert!(turn_aborted.load(Ordering::SeqCst), "running turn was aborted");
    assert!(job_exited.load(Ordering::SeqCst), "background job exited before commit");
    assert!(provenance.is_completion_suppressed(handle.id.as_str(), Some(&job_id), None), "completion wake durably suppressed");
    assert_eq!(rows(&handle), vec![("user", "t1".into()), ("assistant", "re: t1".into())]);
}

// ── 6. Crash injected at EVERY phase boundary followed by restart ────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_crash_at_each_phase_boundary_recovers_consistently_on_restart() {
    // 6a. Crash after Stopping persisted -> restart abandons cleanly; conversation & files untouched.
    {
        let mut env = UndoTestEnv::new();
        let handle = env.start_thread().await;
        env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
        env.run_turn(&handle, "t1", "sub-1").await;
        env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
        let sub2 = env.run_turn(&handle, "t2", "sub-2").await;
        let preview = env.preview(&handle, &sub2).await;

        arm_undo_crash(handle.id.as_str(), "op-c-stopping", UndoCrashPoint::AfterStoppingPersisted);
        let err = env.execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-c-stopping").await;
        clear_undo_crash(handle.id.as_str(), "op-c-stopping");
        assert!(err.is_err(), "injected crash must abort execute");

        let thread_id = handle.id.clone();
        drop(handle);
        let reopened = env.restart_and_reopen(&thread_id).await;
        wait_until(|| {
            reopened
                .cell
                .view
                .load_full()
                .state
                .pending_undo
                .as_ref()
                .and_then(|p| p.receipt.as_ref())
                .is_some_and(|r| matches!(r.outcome, UndoOutcome::Abandoned { .. }))
        })
        .await;
        assert!(!super::undo::is_blocking(reopened.cell.view.load_full().state.pending_undo.as_ref().unwrap()));
        assert_eq!(env.read_ws("a.txt").as_deref(), Some("v2\n"));
        assert_eq!(rows(&reopened).len(), 4);
    }

    // 6b. Crash after Prepared persisted -> manifest exists, 0 workspace files touched -> restart reclaims & abandons with receipt.
    {
        let mut env = UndoTestEnv::new();
        let handle = env.start_thread().await;
        env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
        env.run_turn(&handle, "t1", "sub-1").await;
        env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
        let sub2 = env.run_turn(&handle, "t2", "sub-2").await;
        let preview = env.preview(&handle, &sub2).await;

        arm_undo_crash(handle.id.as_str(), "op-c-prepared", UndoCrashPoint::AfterPreparedPersisted);
        let err = env.execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-c-prepared").await;
        clear_undo_crash(handle.id.as_str(), "op-c-prepared");
        assert!(err.is_err());
        assert_eq!(env.undo_ops_entries(), 1, "manifest was flushed during Prepared");

        let thread_id = handle.id.clone();
        drop(handle);
        let reopened = env.restart_and_reopen(&thread_id).await;
        wait_until(|| {
            reopened
                .cell
                .view
                .load_full()
                .state
                .pending_undo
                .as_ref()
                .and_then(|p| p.receipt.as_ref())
                .is_some_and(|r| matches!(r.outcome, UndoOutcome::Abandoned { .. }))
        })
        .await;
        assert!(!super::undo::is_blocking(reopened.cell.view.load_full().state.pending_undo.as_ref().unwrap()));
        assert_eq!(env.read_ws("a.txt").as_deref(), Some("v2\n"));
        assert_eq!(rows(&reopened).len(), 4);
        // The receipt is stored before the directory is reclaimed, so the reclaim lands after it.
        wait_until(|| env.undo_ops_entries() == 0).await;
    }

    // 6c. Crash after Installing persisted (before files applied) -> restart resumes forward to Committed.
    {
        let mut env = UndoTestEnv::new();
        let handle = env.start_thread().await;
        env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
        env.run_turn(&handle, "t1", "sub-1").await;
        env.plan_edits("t2", vec![("a.txt", Some("v2\n")), ("b.txt", Some("new\n"))]);
        let sub2 = env.run_turn(&handle, "t2", "sub-2").await;
        let preview = env.preview(&handle, &sub2).await;

        arm_undo_crash(handle.id.as_str(), "op-c-installing", UndoCrashPoint::AfterInstallingPersistedBeforeFiles);
        let err = env.execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-c-installing").await;
        clear_undo_crash(handle.id.as_str(), "op-c-installing");
        assert!(err.is_err());

        let thread_id = handle.id.clone();
        drop(handle);
        let reopened = env.restart_and_reopen(&thread_id).await;
        wait_until(|| {
            reopened.cell.view.load_full().state.pending_undo.as_ref().and_then(|p| p.receipt.as_ref()).is_some_and(|r| r.outcome == UndoOutcome::Committed)
        })
        .await;
        assert_eq!(env.read_ws("a.txt").as_deref(), Some("v1\n"));
        assert_eq!(env.read_ws("b.txt"), None);
        assert_eq!(rows(&reopened), vec![("user", "t1".into()), ("assistant", "re: t1".into())]);
        let receipt = reopened.cell.view.load_full().state.pending_undo.as_ref().unwrap().receipt.clone().unwrap();
        assert_eq!(receipt.restored_prompt.as_ref().map(|p| p.text.as_str()), Some("t2"));
        wait_until(|| env.undo_ops_entries() == 0).await;
    }

    // 6d. Crash after files installed, BEFORE conversation cut -> restart finishes cutting conversation (no disagreement!).
    {
        let mut env = UndoTestEnv::new();
        let handle = env.start_thread().await;
        env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
        env.run_turn(&handle, "t1", "sub-1").await;
        env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
        let sub2 = env.run_turn(&handle, "t2", "sub-2").await;
        let preview = env.preview(&handle, &sub2).await;

        arm_undo_crash(handle.id.as_str(), "op-c-after-files", UndoCrashPoint::AfterFilesInstalledBeforeCut);
        let err = env.execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-c-after-files").await;
        clear_undo_crash(handle.id.as_str(), "op-c-after-files");
        assert!(err.is_err());
        // Files were already reverted while conversation still had turn 2!
        assert_eq!(env.read_ws("a.txt").as_deref(), Some("v1\n"));
        assert_eq!(rows(&handle).len(), 4);

        let thread_id = handle.id.clone();
        drop(handle);
        let reopened = env.restart_and_reopen(&thread_id).await;
        wait_until(|| {
            reopened.cell.view.load_full().state.pending_undo.as_ref().and_then(|p| p.receipt.as_ref()).is_some_and(|r| r.outcome == UndoOutcome::Committed)
        })
        .await;
        assert_eq!(env.read_ws("a.txt").as_deref(), Some("v1\n"));
        assert_eq!(rows(&reopened), vec![("user", "t1".into()), ("assistant", "re: t1".into())]);
        wait_until(|| env.undo_ops_entries() == 0).await;
    }

    // 6e. Crash after conversation cut & receipt persisted, BEFORE reclaim -> restart reclaims manifest cleanly.
    {
        let mut env = UndoTestEnv::new();
        let handle = env.start_thread().await;
        env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
        env.run_turn(&handle, "t1", "sub-1").await;
        env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
        let sub2 = env.run_turn(&handle, "t2", "sub-2").await;
        let preview = env.preview(&handle, &sub2).await;

        arm_undo_crash(handle.id.as_str(), "op-c-reclaim", UndoCrashPoint::AfterCutBeforeReclaim);
        let err = env.execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-c-reclaim").await;
        clear_undo_crash(handle.id.as_str(), "op-c-reclaim");
        assert!(err.is_err());
        assert_eq!(env.undo_ops_entries(), 1, "manifest still on disk before reclaim");

        let thread_id = handle.id.clone();
        drop(handle);
        let reopened = env.restart_and_reopen(&thread_id).await;
        wait_until(|| env.undo_ops_entries() == 0).await;
        assert_eq!(env.read_ws("a.txt").as_deref(), Some("v1\n"));
        assert_eq!(rows(&reopened), vec![("user", "t1".into()), ("assistant", "re: t1".into())]);
        let pending = reopened.cell.view.load_full().state.pending_undo.clone().expect("committed receipt retained");
        assert_eq!(pending.receipt.as_ref().map(|r| &r.outcome), Some(&UndoOutcome::Committed));
    }

    // 6f. Crash after Abandoning persisted -> restart completes rollback/reclaim and clears pendingUndo.
    {
        let mut env = UndoTestEnv::new();
        let handle = env.start_thread().await;
        env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
        env.run_turn(&handle, "t1", "sub-1").await;
        env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
        let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

        // Start a running turn 3 that overwrites `a.txt` on disk when aborted during Stopping,
        // so preview passes while clean, `Stopping` completes, `prepare_undo_to_point` refuses,
        // and `abandon_with_rollback` persists `Abandoning` and hits `AfterAbandoningPersisted`.
        let (started_tx, started_rx) = oneshot::channel::<()>();
        let started_tx = Arc::new(Mutex::new(Some(started_tx)));
        let ws_a = env.ws.join("a.txt");
        let ws_text = env.ws_text.clone();
        *env.rig.runs.script.lock().unwrap() = Arc::new(move |run| {
            let started_tx = started_tx.clone();
            let ws_a = ws_a.clone();
            let ws_text = ws_text.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                run.review.start(&ws_text);
                let _ = run.review.ready().await;
                if let Some(tx) = started_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                run.cancel.cancelled().await;
                std::fs::write(&ws_a, "user-changed-during-stop\n").unwrap();
                RunOutcome::Interrupted
            })
        });
        handle
            .request(request(
                "turn/start",
                json!({ "threadId": handle.id, "opId": "op-sub-3", "input": { "prompt": "t3-run", "options": { "clientSubmissionId": "sub-3" } } }),
                "op-sub-3",
            ))
            .await
            .expect("start running turn 3");
        mixdog_rt::time::timeout(Duration::from_secs(5), started_rx).await.expect("turn 3 started").unwrap();

        let preview = env.preview(&handle, &sub2).await;
        arm_undo_crash(handle.id.as_str(), "op-c-abandon", UndoCrashPoint::AfterAbandoningPersisted);
        let err = env.execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-c-abandon").await;
        clear_undo_crash(handle.id.as_str(), "op-c-abandon");
        assert!(err.is_err(), "expected injected crash at AfterAbandoningPersisted, got {err:?}");

        let thread_id = handle.id.clone();
        drop(handle);
        let reopened = env.restart_and_reopen(&thread_id).await;
        wait_until(|| {
            reopened
                .cell
                .view
                .load_full()
                .state
                .pending_undo
                .as_ref()
                .and_then(|p| p.receipt.as_ref())
                .is_some_and(|r| matches!(r.outcome, UndoOutcome::Abandoned { .. }))
        })
        .await;
        assert!(!super::undo::is_blocking(reopened.cell.view.load_full().state.pending_undo.as_ref().unwrap()));
        assert_eq!(env.read_ws("a.txt").as_deref(), Some("user-changed-during-stop\n"));
        assert!(rows(&reopened).len() >= 4, "conversation must not be cut on abandon");
    }
}

// ── 7. Unresolvable crash state -> NeedsAttention + blocking gate + retry ────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_unresolvable_crash_becomes_needs_attention_and_retry_recovers() {
    let mut env = UndoTestEnv::new_with_named_devices();
    let handle = env.start_thread().await;
    env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;
    env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;
    let preview = env.preview(&handle, &sub2).await;

    arm_undo_crash(handle.id.as_str(), "op-needs-attn", UndoCrashPoint::AfterInstallingPersistedBeforeFiles);
    let err = env.execute_from(&handle, ConnectionId(1), &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-needs-attn").await;
    clear_undo_crash(handle.id.as_str(), "op-needs-attn");
    assert!(err.is_err());

    // External third version written while process is down.
    env.write_ws("a.txt", "third-version-by-user\n");

    let thread_id = handle.id.clone();
    drop(handle);
    let reopened = env.restart_and_reopen_with_named_devices(&thread_id).await;

    wait_until(|| reopened.cell.view.load_full().state.pending_undo.as_ref().is_some_and(|p| p.phase == PendingUndoPhase::NeedsAttention)).await;

    let pending = reopened.cell.view.load_full().state.pending_undo.clone().unwrap();
    let receipt = pending.receipt.as_ref().expect("needsAttention receipt");
    match &receipt.outcome {
        UndoOutcome::NeedsAttention { paths, .. } => {
            assert!(paths.iter().any(|p| p == "a.txt"), "expected a.txt in NeedsAttention paths, got {paths:?}");
        }
        other => panic!("expected NeedsAttention, got {other:?}"),
    }
    assert_eq!(env.read_ws("a.txt").as_deref(), Some("third-version-by-user\n"), "third version must not be overwritten");

    // While in NeedsAttention, new turns are blocked with `undoPending`.
    let blocked =
        reopened.request(request("turn/start", json!({ "threadId": thread_id, "opId": "op-blocked", "input": { "prompt": "nope" } }), "op-blocked")).await;
    assert!(matches!(blocked, Err(CoreError::DomainError { ref code, .. }) if code.as_deref() == Some(UNDO_PENDING_CODE)), "got {blocked:?}");

    // User resolves the conflicting file back to v2 and retries `thread/undo` with the same opId from ConnectionId(2):
    // retry succeeds and commits, and the non-executing device does NOT receive `restoredPrompt`.
    env.write_ws("a.txt", "v2\n");
    let retry_other = env
        .execute_from(&reopened, ConnectionId(2), &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-needs-attn")
        .await
        .expect("retry succeeds");
    assert_eq!(retry_other.outcome, UndoOutcome::Committed);
    assert!(retry_other.restored_prompt.is_none(), "non-executing device must not receive restoredPrompt");
    assert_eq!(env.read_ws("a.txt").as_deref(), Some("v1\n"));
    assert_eq!(rows(&reopened), vec![("user", "t1".into()), ("assistant", "re: t1".into())]);
    assert_eq!(env.undo_ops_entries(), 0);

    // Executing device (`ConnectionId(1)`) replays with the same opId and receives `restoredPrompt` stamped with its device.
    let retry_owner = env.execute_tokenless_from(&reopened, ConnectionId(1), "op-needs-attn").await.expect("owner replay");
    let offer = retry_owner.restored_prompt.as_ref().expect("restored prompt for executing device");
    assert_eq!(offer.text, "t2");
    assert_eq!(offer.device, "desktop-1");
    assert_eq!(offer.op_id.as_str(), "op-needs-attn");
}

// ── 8. Item 1: Explicit abandon + untouched file abandons cleanly ───────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_explicit_abandon_rolls_back_installed_keeps_user_edits_and_untouched_abandons_cleanly() {
    // Part A: 2-file turn crashes after both files installed; user edits a.txt while b.txt stays at v1.
    // Explicit `thread/undo/abandon` restores b.txt to v2, keeps user's a.txt, lists a.txt in receipt,
    // leaves conversation uncut, and clears the pending lock.
    {
        let mut env = UndoTestEnv::new();
        let handle = env.start_thread().await;
        env.plan_edits("t1", vec![("a.txt", Some("a-v1\n")), ("b.txt", Some("b-v1\n"))]);
        env.run_turn(&handle, "t1", "sub-1").await;
        env.plan_edits("t2", vec![("a.txt", Some("a-v2\n")), ("b.txt", Some("b-v2\n"))]);
        let sub2 = env.run_turn(&handle, "t2", "sub-2").await;
        let preview = env.preview(&handle, &sub2).await;

        arm_undo_crash(handle.id.as_str(), "op-abandon-a", UndoCrashPoint::AfterFilesInstalledBeforeCut);
        let err = env.execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-abandon-a").await;
        clear_undo_crash(handle.id.as_str(), "op-abandon-a");
        assert!(err.is_err());
        assert_eq!(env.read_ws("a.txt").as_deref(), Some("a-v1\n"));
        assert_eq!(env.read_ws("b.txt").as_deref(), Some("b-v1\n"));

        // User modifies a.txt while b.txt remains exactly as undo left it.
        env.write_ws("a.txt", "user-kept-a\n");

        let thread_id = handle.id.clone();
        drop(handle);
        let reopened = env.restart_and_reopen(&thread_id).await;
        wait_until(|| reopened.cell.view.load_full().state.pending_undo.as_ref().is_some_and(|p| p.phase == PendingUndoPhase::NeedsAttention)).await;

        let abandoned = env.abandon(&reopened, "op-abandon-a").await.expect("explicit abandon succeeds");
        match &abandoned.outcome {
            UndoOutcome::Abandoned { paths, .. } => {
                assert_eq!(paths, &vec!["a.txt".to_owned()], "user-changed path must be listed in receipt");
            }
            other => panic!("expected Abandoned, got {other:?}"),
        }
        assert_eq!(env.read_ws("a.txt").as_deref(), Some("user-kept-a\n"), "user-edited file must stay untouched");
        assert_eq!(env.read_ws("b.txt").as_deref(), Some("b-v2\n"), "unchanged installed file must roll back to v2");
        assert_eq!(rows(&reopened).len(), 4, "conversation must remain uncut");
        let pending = reopened.cell.view.load_full().state.pending_undo.clone().expect("abandoned receipt carried");
        assert!(!super::undo::is_blocking(&pending), "pending lock must be cleared");
        assert!(env.undo_ops_entries() >= 1, "op directory must stay on disk when workspace is not verified restored");

        // New turn is now unblocked.
        env.run_turn(&reopened, "t3", "sub-3").await;
        assert_eq!(rows(&reopened).len(), 6);
    }

    // Part B: Crash in Prepared (0 files touched), user edits a.txt before reopen -> recovery abandons
    // cleanly without calling the user's newer version of an untouched file a rollback failure.
    {
        let mut env = UndoTestEnv::new();
        let handle = env.start_thread().await;
        env.plan_edits("t1", vec![("a.txt", Some("a-v1\n"))]);
        env.run_turn(&handle, "t1", "sub-1").await;
        env.plan_edits("t2", vec![("a.txt", Some("a-v2\n"))]);
        let sub2 = env.run_turn(&handle, "t2", "sub-2").await;
        let preview = env.preview(&handle, &sub2).await;

        arm_undo_crash(handle.id.as_str(), "op-abandon-untouched", UndoCrashPoint::AfterPreparedPersisted);
        let err = env.execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-abandon-untouched").await;
        clear_undo_crash(handle.id.as_str(), "op-abandon-untouched");
        assert!(err.is_err());

        // User edits untouched a.txt before recovery runs.
        env.write_ws("a.txt", "user-newer-untouched\n");

        let thread_id = handle.id.clone();
        drop(handle);
        let reopened = env.restart_and_reopen(&thread_id).await;
        wait_until(|| {
            reopened
                .cell
                .view
                .load_full()
                .state
                .pending_undo
                .as_ref()
                .and_then(|p| p.receipt.as_ref())
                .is_some_and(|r| matches!(r.outcome, UndoOutcome::Abandoned { .. }))
        })
        .await;
        let pending = reopened.cell.view.load_full().state.pending_undo.clone().unwrap();
        assert!(!super::undo::is_blocking(&pending));
        match &pending.receipt.as_ref().unwrap().outcome {
            UndoOutcome::Abandoned { paths, .. } => assert!(paths.is_empty(), "untouched file must not be listed as conflict: {paths:?}"),
            other => panic!("expected clean Abandoned, got {other:?}"),
        }
        assert_eq!(env.read_ws("a.txt").as_deref(), Some("user-newer-untouched\n"));
        assert_eq!(rows(&reopened).len(), 4);
    }
}

// ── 9. Item 3: Fork must not carry pendingUndo or its receipt ─────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_fork_does_not_carry_pending_undo_or_receipt() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;
    env.run_turn(&handle, "t1", "sub-1").await;
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;
    let preview = env.preview(&handle, &sub2).await;

    let resp = env.execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationOnly, "op-undo-before-fork").await.unwrap();
    assert_eq!(resp.outcome, UndoOutcome::Committed);
    assert!(handle.cell.view.load_full().state.pending_undo.is_some(), "source carries settled receipt");

    let Reply::Value(fork) = handle
        .request(request("thread/fork", json!({ "threadId": handle.id, "opId": "op-fork-after-undo" }), "op-fork-after-undo"))
        .await
        .expect("fork succeeds")
    else {
        panic!("fork returns value");
    };
    let heir_id = ThreadId::from(fork["thread"]["id"].as_str().expect("heir id"));
    let heir_header = env.rig.store.stored_header(&heir_id).expect("heir stored header");
    assert!(!heir_header.contains_key(super::undo::PENDING_UNDO_KEY), "forked header must not carry pendingUndo: {heir_header:?}");
    let heir = env.directory.open_handle(&heir_id, &CallContext::internal("fork-check")).await.expect("open heir");
    assert!(heir.cell.view.load_full().state.pending_undo.is_none(), "forked view must have no pendingUndo");
}

// ── 10. Item 4: Preview->claim race for starting turns + abort starting turn ──

struct GatedStartGoals {
    inner: mixdog_core_goal::goal::GoalRuntime,
    reached: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    holding: AtomicBool,
    /// Holds the next turn's settlement (`turn_settled`) until `release`.
    settle_holding: AtomicBool,
}

#[async_trait]
impl mixdog_core_goal::goal::hooks::GoalTurnHooks for GatedStartGoals {
    async fn turn_started(&self, thread: &ThreadId) -> mixdog_core_goal::goal::GoalResult<Option<mixdog_core_goal::goal::js::Goal>> {
        self.inner.turn_started(thread).await
    }
    async fn turn_settled(&self, thread: &ThreadId, detail: serde_json::Value) -> mixdog_core_goal::goal::GoalResult<Option<mixdog_core_goal::goal::js::Goal>> {
        if self.settle_holding.swap(false, Ordering::SeqCst) {
            self.reached.notify_waiters();
            self.release.notified().await;
        }
        self.inner.turn_settled(thread, detail).await
    }
    async fn archive_completed_on_user_input(&self, thread: &ThreadId) -> mixdog_core_goal::goal::GoalResult<Option<mixdog_core_goal::goal::js::Goal>> {
        mixdog_core_goal::goal::hooks::GoalTurnHooks::archive_completed_on_user_input(&self.inner, thread).await
    }
    async fn reactivate_usage_limited(
        &self,
        thread: &ThreadId,
        goal_id: &str,
        admission: mixdog_core_goal::goal::Admission,
    ) -> mixdog_core_goal::goal::GoalResult<Option<mixdog_core_goal::goal::js::Goal>> {
        mixdog_core_goal::goal::hooks::GoalTurnHooks::reactivate_usage_limited(&self.inner, thread, goal_id, admission).await
    }
}

#[async_trait]
impl mixdog_core_goal::goal::hooks::GoalContinuationHooks for GatedStartGoals {
    async fn continuation(
        &self,
        thread: &ThreadId,
        input: mixdog_core_goal::goal::ContinuationInput,
    ) -> mixdog_core_goal::goal::GoalResult<mixdog_core_goal::goal::Continuation> {
        mixdog_core_goal::goal::hooks::GoalContinuationHooks::continuation(&self.inner, thread, input).await
    }
    fn reset_continuation_rules(&self, thread: &ThreadId) -> mixdog_core_goal::goal::GoalResult<()> {
        mixdog_core_goal::goal::hooks::GoalContinuationHooks::reset_continuation_rules(&self.inner, thread)
    }
}

#[async_trait]
impl mixdog_core_goal::goal::hooks::GoalViewHooks for GatedStartGoals {
    async fn goal_status(&self, thread: &ThreadId) -> mixdog_core_goal::goal::GoalResult<Option<mixdog_core_goal::goal::js::Goal>> {
        mixdog_core_goal::goal::hooks::GoalViewHooks::goal_status(&self.inner, thread).await
    }
    async fn stored_goal(&self, thread: &ThreadId) -> mixdog_core_goal::goal::GoalResult<Option<mixdog_core_goal::goal::js::Goal>> {
        if self.holding.swap(false, Ordering::SeqCst) {
            self.reached.notify_waiters();
            self.release.notified().await;
        }
        mixdog_core_goal::goal::hooks::GoalViewHooks::stored_goal(&self.inner, thread).await
    }
    async fn goal_control(&self, thread: &ThreadId, request: serde_json::Value) -> mixdog_core_goal::goal::GoalResult<serde_json::Value> {
        mixdog_core_goal::goal::hooks::GoalViewHooks::goal_control(&self.inner, thread, request).await
    }
    fn on_goal_change(&self, listener: Box<dyn Fn(&mixdog_core_goal::goal::GoalEvent) + Send + Sync>) -> mixdog_core_goal::goal::Subscription {
        mixdog_core_goal::goal::hooks::GoalViewHooks::on_goal_change(&self.inner, listener)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_claim_rejects_turn_starting_since_preview_and_aborts_previewed_starting_turn() {
    let mut env = UndoTestEnv::new();
    let reached = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let holding = AtomicBool::new(false);
    let gated = Arc::new(GatedStartGoals {
        inner: env.rig.goals.clone(),
        reached: reached.clone(),
        release: release.clone(),
        holding,
        settle_holding: AtomicBool::new(false),
    });
    let mut parts = env.rig.deps_parts(env.rig.store.clone());
    parts.turn_review = Arc::new(test_review(&env.review_dir));
    parts.goals = gated.clone();
    env.directory = Arc::new(SessionDirectory::new(Arc::new(parts)));

    let handle = env.start_thread().await;
    env.run_turn(&handle, "t1", "sub-1").await;
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    // 1. Preview while idle.
    let stale_preview = env.preview(&handle, &sub2).await;

    // 2. Start turn 3 and hold it in `starting` inside `stored_goal`.
    gated.holding.store(true, Ordering::SeqCst);
    let h_start = handle.clone();
    let start_task = tokio::spawn(async move {
        h_start
            .request(request(
                "turn/start",
                json!({ "threadId": h_start.id, "opId": "op-sub-3", "input": { "prompt": "t3", "options": { "clientSubmissionId": "sub-3" } } }),
                "op-sub-3",
            ))
            .await
    });
    mixdog_rt::time::timeout(Duration::from_secs(5), reached.notified()).await.expect("turn 3 entered starting");

    // 3. Stale idle preview MUST fail with `scopeChanged` because turn 3 is now `starting`.
    let stale_resp = env
        .execute(&handle, &stale_preview.position, &stale_preview.preview_token, UndoMode::ConversationOnly, "op-stale-starting")
        .await
        .expect("returns ScopeChanged");
    assert_eq!(stale_resp.outcome, UndoOutcome::ScopeChanged, "claim must reject when a turn entered starting since preview");

    // 4. Fresh preview while turn 3 is `starting`, then execute: undo claims, aborts the starting turn,
    //    waits for it to settle once `stored_goal` releases, and commits cleanly without turn 3 ever running.
    let starting_preview = env.preview(&handle, &sub2).await;
    let h_undo = handle.clone();
    let pos = starting_preview.position.clone();
    let tok = starting_preview.preview_token.clone();
    let undo_task = tokio::spawn(async move {
        h_undo
            .request(request(
                "thread/undo",
                json!({ "threadId": h_undo.id, "position": pos, "previewToken": tok, "mode": "conversationOnly", "opId": "op-abort-starting" }),
                "op-abort-starting",
            ))
            .await
    });

    // Wait until undo enters `Stopping` (waiting for the starting turn to finish aborting), then release `stored_goal`.
    wait_until(|| {
        handle
            .cell
            .view
            .load_full()
            .state
            .pending_undo
            .as_ref()
            .is_some_and(|p| p.op_id.as_str() == "op-abort-starting" && p.phase == PendingUndoPhase::Stopping)
    })
    .await;
    release.notify_waiters();

    let start_res = mixdog_rt::time::timeout(Duration::from_secs(5), start_task).await.expect("start finishes").unwrap();
    assert!(start_res.is_err(), "starting turn must be aborted by undo, got {start_res:?}");

    let Reply::Value(val) = mixdog_rt::time::timeout(Duration::from_secs(5), undo_task).await.expect("undo finishes").unwrap().expect("undo ok") else {
        panic!("undo returns value");
    };
    let committed: ThreadUndoResponse = serde_json::from_value(val).unwrap();
    assert_eq!(committed.outcome, UndoOutcome::Committed);
    assert_eq!(rows(&handle), vec![("user", "t1".into()), ("assistant", "re: t1".into())]);
}

/// A turn's settlement ends after its end is out and `busy` is already false: a preview taken in between is stale, and
/// the thread's undo scope is what tells a client so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_undo_scope_moves_when_a_turns_settlement_ends() {
    let mut env = UndoTestEnv::new();
    let reached = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let gated = Arc::new(GatedStartGoals {
        inner: env.rig.goals.clone(),
        reached: reached.clone(),
        release: release.clone(),
        holding: AtomicBool::new(false),
        settle_holding: AtomicBool::new(false),
    });
    let mut parts = env.rig.deps_parts(env.rig.store.clone());
    parts.turn_review = Arc::new(test_review(&env.review_dir));
    parts.goals = gated.clone();
    env.directory = Arc::new(SessionDirectory::new(Arc::new(parts)));
    let scope = |handle: &SessionHandle| handle.cell.view.load_full().state.undo_scope.clone();

    let handle = env.start_thread().await;
    env.run_turn(&handle, "t1", "sub-1").await;
    assert!(scope(&handle).is_some(), "a thread publishes its undo scope");

    gated.settle_holding.store(true, Ordering::SeqCst);
    let settling = reached.notified();
    handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-sub-2", "input": { "prompt": "t2", "options": { "clientSubmissionId": "sub-2" } } }),
            "op-sub-2",
        ))
        .await
        .expect("turn/start");
    mixdog_rt::time::timeout(Duration::from_secs(5), settling).await.expect("turn 2 reached its settlement");
    // The turn's end is stored and published: nothing else a client reads of it moves from here on.
    wait_until(|| idle(&handle) && handle.cell.unacked.load(Ordering::SeqCst) == 0).await;
    // Busy ends before the settlement, which is still held here.
    wait_until(|| handle.cell.view.load_full().state.runtime.as_ref().map(|runtime| runtime.busy) == Some(false)).await;
    caught_up(&handle).await;
    let settling_scope = scope(&handle);

    release.notify_one();
    wait_until(|| settled_idle(&handle)).await;
    caught_up(&handle).await;
    assert_ne!(scope(&handle), settling_scope, "the settlement's end moves the undo scope");
}

/// A row saved while a turn runs changes the preview token (the token hashes the rows after the cut), so it moves the scope
/// too: the stamp alone carries the log's end only while idle.
#[test]
fn a_row_saved_during_a_running_turn_moves_the_undo_scope() {
    use crate::session::undo::UndoActivityStamp;
    use crate::session::undo::undo_scope_digest;

    let running = UndoActivityStamp {
        history_rev: 3,
        idle_acked_end: None,
        runs_begun: 2,
        start_seq: 2,
        turns_closed: 1,
        starting: false,
        settling: false,
        running_turn: None,
        queued_qids: Vec::new(),
    };
    assert_ne!(undo_scope_digest(&running, 40, false, &[]), undo_scope_digest(&running, 41, false, &[]));
}

// ── 11. Item 5: Driver error -> durable NeedsAttention, retryable & abandonable ──

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_driver_error_becomes_durable_needs_attention_retryable_and_abandonable() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;
    env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;
    env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;
    let preview = env.preview(&handle, &sub2).await;

    // Make the next store read of the thread fail during `run_stopping_phase` (`read_undo_scope`),
    // AFTER `Stopping` was persisted, by marking the thread damaged on the next `Prepared` write?
    // Even cleaner: fail the barrier once when persisting `Prepared` (so `Stopping` succeeds, then
    // `persist_state(Prepared)` fails with a real durability error inside `drive_undo`, and
    // `set_needs_attention`'s subsequent `persist_state` succeeds!).
    let fail_prepared = || {
        Some((
            Box::new(|r: &mixdog_store::schema::record::Record| {
                matches!(
                    r,
                    mixdog_store::schema::record::Record::Meta(m)
                        if matches!(
                            &m.change,
                            mixdog_store::schema::blob::Slot::Inline(ch)
                                if ch.set.get(super::undo::PENDING_UNDO_KEY)
                                    .and_then(|v| v.pointer("/public/phase"))
                                    .and_then(serde_json::Value::as_str)
                                    == Some("prepared")
                        )
                )
            }) as Box<dyn Fn(&mixdog_store::schema::record::Record) -> bool + Send>,
            false,
        ))
    };
    *env.rig.store.fail_when.lock().unwrap() = fail_prepared();

    let resp = env
        .execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-driver-err")
        .await
        .expect("driver error must settle into durable NeedsAttention rather than silent blocking error");
    match &resp.outcome {
        UndoOutcome::NeedsAttention { detail, .. } => {
            assert!(detail.as_deref().is_some_and(|d| !d.is_empty()), "NeedsAttention must carry error cause: {detail:?}");
        }
        other => panic!("expected NeedsAttention, got {other:?}"),
    }
    let pending = handle.cell.view.load_full().state.pending_undo.clone().expect("durable NeedsAttention");
    assert_eq!(pending.phase, PendingUndoPhase::NeedsAttention);

    // Abandonable in the same process:
    let abandoned = env.abandon(&handle, "op-driver-err").await.expect("abandon in same process");
    assert!(matches!(abandoned.outcome, UndoOutcome::Abandoned { .. }));
    assert_eq!(env.read_ws("a.txt").as_deref(), Some("v2\n"));
    assert_eq!(rows(&handle).len(), 4);

    // Now test the retryable-in-same-process path as well with a second op.
    let preview2 = env.preview(&handle, &sub2).await;
    *env.rig.store.fail_when.lock().unwrap() = fail_prepared();
    let resp2 = env
        .execute(&handle, &preview2.position, &preview2.preview_token, UndoMode::ConversationAndFiles, "op-driver-err-retry")
        .await
        .expect("second driver error -> NeedsAttention");
    assert!(matches!(resp2.outcome, UndoOutcome::NeedsAttention { .. }));

    // Retry in the same process with tokenless `opId` succeeds and commits!
    let Reply::Value(retry_val) = handle
        .request(request("thread/undo", json!({ "threadId": handle.id, "opId": "op-driver-err-retry" }), "op-driver-err-retry"))
        .await
        .expect("retry in same process succeeds")
    else {
        panic!("retry returns value");
    };
    let retried: ThreadUndoResponse = serde_json::from_value(retry_val).unwrap();
    assert_eq!(retried.outcome, UndoOutcome::Committed);
    assert_eq!(env.read_ws("a.txt").as_deref(), Some("v1\n"));
    assert_eq!(rows(&handle).len(), 2);
}

// ── 12. Item 6: Lock covers delete, compact, askSide, queue edits, rewind, clear ──

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_pending_lock_blocks_delete_compact_ask_side_and_queue_edits() {
    let mut env = UndoTestEnv::new();
    let handle = env.start_thread().await;
    env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;
    env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;
    let preview = env.preview(&handle, &sub2).await;

    // Put thread into durable NeedsAttention.
    arm_undo_crash(handle.id.as_str(), "op-lock-all", UndoCrashPoint::AfterInstallingPersistedBeforeFiles);
    let _ = env.execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-lock-all").await;
    clear_undo_crash(handle.id.as_str(), "op-lock-all");
    env.write_ws("a.txt", "third-version\n");

    let thread_id = handle.id.clone();
    drop(handle);
    let reopened = env.restart_and_reopen(&thread_id).await;
    wait_until(|| reopened.cell.view.load_full().state.pending_undo.as_ref().is_some_and(|p| p.phase == PendingUndoPhase::NeedsAttention)).await;

    let assert_undo_pending = |label: &str, res: Result<Reply, CoreError>| {
        assert!(
            matches!(res, Err(CoreError::DomainError { ref code, .. }) if code.as_deref() == Some(UNDO_PENDING_CODE)),
            "{label} must fail with undoPending, got {res:?}"
        );
    };

    assert_undo_pending("thread/delete", reopened.request(request("thread/delete", json!({ "threadId": thread_id, "opId": "op-del" }), "op-del")).await);
    assert_undo_pending(
        "thread/compact/start",
        reopened.request(request("thread/compact/start", json!({ "threadId": thread_id, "opId": "op-cmp" }), "op-cmp")).await,
    );
    assert_undo_pending(
        "thread/compact/schedule",
        reopened.request(request("thread/compact/schedule", json!({ "threadId": thread_id, "opId": "op-cmps", "when": "afterTurn" }), "op-cmps")).await,
    );
    assert_undo_pending(
        "thread/askSide",
        reopened.request(request("thread/askSide", json!({ "threadId": thread_id, "opId": "op-side", "prompt": "hi" }), "op-side")).await,
    );
    assert_undo_pending(
        "thread/queue/delete",
        reopened.request(request("thread/queue/delete", json!({ "threadId": thread_id, "opId": "op-qdel", "queueIds": ["q1"] }), "op-qdel")).await,
    );
    assert_undo_pending(
        "thread/rewind",
        reopened.request(request("thread/rewind", json!({ "threadId": thread_id, "opId": "op-rew", "itemId": sub2 }), "op-rew")).await,
    );
    assert_undo_pending("thread/clear", reopened.request(request("thread/clear", json!({ "threadId": thread_id, "opId": "op-clr" }), "op-clr")).await);

    // Abandon clears the lock and explicit thread/delete now succeeds.
    env.abandon(&reopened, "op-lock-all").await.expect("abandon clears lock");
    // The lock a delete reads is published at the end of the actor's step, after the abandon's reply.
    wait_until(|| !reopened.cell.undo_blocking.load(std::sync::atomic::Ordering::SeqCst)).await;
    let deleted = reopened.request(request("thread/delete", json!({ "threadId": thread_id, "opId": "op-del-after" }), "op-del-after")).await;
    assert!(deleted.is_ok(), "thread/delete must succeed after abandon, got {deleted:?}");
}

// ── 13. Item 7: Post-cut queued follow-ups & scheduled compaction dropped ──

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_cut_drops_post_cut_queued_followups_and_scheduled_compaction() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;
    env.run_turn(&handle, "t1", "sub-1").await;

    // Make turn 2 wait until aborted, and count any unexpected turn starts after undo.
    let (started_tx, started_rx) = oneshot::channel();
    let started_tx = Arc::new(Mutex::new(Some(started_tx)));
    let ran_followup = Arc::new(AtomicBool::new(false));
    let ran_followup_c = ran_followup.clone();
    *env.rig.runs.script.lock().unwrap() = Arc::new(move |run| {
        let started_tx = started_tx.clone();
        let ran_followup = ran_followup_c.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let text = match &run.input.prompt {
                mixdog_protocol::PromptContent::Text(t) => t.clone(),
                mixdog_protocol::PromptContent::Parts(_) => String::new(),
            };
            if text == "queued-followup" {
                ran_followup.store(true, Ordering::SeqCst);
            }
            if text == "t3-after-cut" {
                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from(format!("a-{}", run.turn)),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body: json!({ "text": "re: t3-after-cut" }),
                        prompt: None,
                    })
                    .await
                    .expect("commit t3");
                return RunOutcome::Completed(Default::default());
            }
            if let Some(tx) = started_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            run.cancel.cancelled().await;
            RunOutcome::Interrupted
        })
    });

    handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-t2", "input": { "prompt": "t2-running", "options": { "clientSubmissionId": "sub-2" } } }),
            "op-t2",
        ))
        .await
        .expect("start t2");
    mixdog_rt::time::timeout(Duration::from_secs(5), started_rx).await.expect("t2 running").unwrap();

    // Queue a follow-up during running turn 2 AND schedule compaction `afterTurn`.
    handle
        .request(request("turn/start", json!({ "threadId": handle.id, "opId": "op-q-follow", "input": { "prompt": "queued-followup" } }), "op-q-follow"))
        .await
        .expect("enqueue follow-up");
    handle
        .request(request("thread/compact/schedule", json!({ "threadId": handle.id, "opId": "op-sched-cmp", "when": "afterTurn" }), "op-sched-cmp"))
        .await
        .expect("schedule compact afterTurn");
    wait_until(|| !handle.cell.queue.load().is_empty()).await;

    // Undo to turn 2 (`ConversationOnly`).
    let preview = env.preview(&handle, "sub-2").await;
    let resp = env.execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationOnly, "op-undo-cut-drop").await.expect("undo commits");
    assert_eq!(resp.outcome, UndoOutcome::Committed);

    // Yield to allow any spurious UndoFlightEnded drain/compaction to fire if broken.
    tokio::time::sleep(Duration::from_millis(100)).await;
    caught_up(&handle).await;

    assert!(handle.cell.queue.load().is_empty(), "queued follow-up submitted during removed turn must be dropped");
    assert!(!ran_followup.load(Ordering::SeqCst), "dropped follow-up must never start after UndoFlightEnded");
    assert!(env.rig.compaction.calls.lock().unwrap().is_empty(), "scheduled compaction must not run after cut");
    assert!(idle(&handle), "session must remain idle after cut");
    assert_eq!(rows(&handle), vec![("user", "t1".into()), ("assistant", "re: t1".into())]);

    // Run a subsequent turn after the cut: if `compact_scheduled` had survived the cut, settling this turn
    // would fire `run_scheduled_compaction`. Verify no compaction runs.
    env.run_turn(&handle, "t3-after-cut", "sub-3").await;
    assert!(env.rig.compaction.calls.lock().unwrap().is_empty(), "cleared afterTurn compaction must not fire on later turn");
}

// ── 14. Item 8: Tokenless opId-only retry + replay after cleared receipt ──

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_tokenless_retry_and_replay_after_cleared_receipt() {
    let mut env = UndoTestEnv::new();
    let handle = env.start_thread().await;
    env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;
    env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;
    let preview = env.preview(&handle, &sub2).await;

    // Enter NeedsAttention.
    arm_undo_crash(handle.id.as_str(), "op-tokenless", UndoCrashPoint::AfterInstallingPersistedBeforeFiles);
    let _ = env.execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-tokenless").await;
    clear_undo_crash(handle.id.as_str(), "op-tokenless");
    env.write_ws("a.txt", "third\n");

    let thread_id = handle.id.clone();
    drop(handle);
    let reopened = env.restart_and_reopen(&thread_id).await;
    wait_until(|| reopened.cell.view.load_full().state.pending_undo.as_ref().is_some_and(|p| p.phase == PendingUndoPhase::NeedsAttention)).await;

    // Resolve disk file and retry with ONLY `{ threadId, opId }` (no previewToken, position, mode).
    env.write_ws("a.txt", "v2\n");
    let Reply::Value(retry_val) = reopened
        .request(request("thread/undo", json!({ "threadId": thread_id, "opId": "op-tokenless" }), "op-tokenless"))
        .await
        .expect("tokenless opId-only retry succeeds")
    else {
        panic!("thread/undo returns value");
    };
    let committed: ThreadUndoResponse = serde_json::from_value(retry_val).unwrap();
    assert_eq!(committed.outcome, UndoOutcome::Committed);
    assert_eq!(committed.removed_turns, 1);

    // Start a new turn so the settled `pendingUndo` receipt is cleared from the header.
    env.run_turn(&reopened, "t3", "sub-3").await;
    assert!(reopened.cell.view.load_full().state.pending_undo.is_none(), "settled receipt cleared by new turn");

    // Replay with the same `opId` (both tokenless and with the old already-cut position):
    // MUST return the committed outcome, NOT ItemNotFound or InvalidParams.
    let Reply::Value(replay_val) = reopened
        .request(request("thread/undo", json!({ "threadId": thread_id, "opId": "op-tokenless" }), "op-tokenless"))
        .await
        .expect("same-opId replay after cleared receipt succeeds")
    else {
        panic!("replay returns value");
    };
    let replayed: ThreadUndoResponse = serde_json::from_value(replay_val).unwrap();
    assert_eq!(replayed.outcome, UndoOutcome::Committed);
    assert_eq!(replayed.removed_turns, committed.removed_turns);
    assert_eq!(replayed.removed_messages, committed.removed_messages);
}

// ── 15. Item 9: Per-device restoredPrompt scoping & non-owner preservation ──

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_restored_prompt_scoped_to_executing_device_and_preserved_across_other_device_turn() {
    let env = UndoTestEnv::new_with_named_devices_and_real_feeds();
    let handle = env.start_thread().await;
    env.run_turn(&handle, "t1", "sub-1").await;
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    // Subscribe two live connections: ConnectionId(1) ("desktop-1") and ConnectionId(2) ("desktop-2").
    let conn1 = mixdog_core_api::mock::MockConnection::new(ConnectionId(1), mixdog_core_api::mock::MockLimits::default());
    let conn2 = mixdog_core_api::mock::MockConnection::new(ConnectionId(2), mixdog_core_api::mock::MockLimits::default());
    async fn attach_conn(
        h: &SessionHandle,
        conn: &mixdog_core_api::mock::MockConnection,
        sub_name: &str,
    ) -> (Arc<dyn mixdog_core_api::FeedSource>, mixdog_core_api::ids::SubscriptionId) {
        let sub_id = mixdog_core_api::ids::SubscriptionId::from(sub_name);
        let Reply::Subscribe(sub) = h
            .request(UndoTestEnv::request_from(conn.id(), "thread/resume", json!({ "threadId": h.id, "window": { "lastItems": 32 } }), sub_name))
            .await
            .expect("resume")
        else {
            panic!("resume subscribes");
        };
        let attached = mixdog_core_api::feed::subscribe(&sub.feed, sub_id.clone(), sub.window, sub.resume_from, conn).expect("attach");
        mixdog_core_api::sink::ConnectionSink::send_control_release(conn, bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
        let _ = conn.drain_text_until(|frames| frames.iter().any(|f| f.contains("thread/snapshot"))).await;
        (sub.feed, sub_id)
    }
    let (feed1, sub1_id) = attach_conn(&handle, &conn1, "sub-dev1").await;
    let (feed2, sub2_id) = attach_conn(&handle, &conn2, "sub-dev2").await;

    // ConnectionId(1) previews and executes undo.
    let preview = env.preview(&handle, &sub2).await;
    let resp = env
        .execute_from(&handle, ConnectionId(1), &preview.position, &preview.preview_token, UndoMode::ConversationOnly, "op-dev-scope")
        .await
        .expect("undo commits");
    assert_eq!(resp.outcome, UndoOutcome::Committed);
    assert_eq!(resp.restored_prompt.as_ref().map(|p| p.device.as_str()), Some("desktop-1"));

    // Live `thread/pendingUndo/updated` frame with committed receipt:
    // conn1 ("desktop-1") MUST receive `restoredPrompt`, conn2 ("desktop-2") MUST NOT.
    let frames1 = conn1.drain_text_until(|fs| fs.iter().any(|f| f.contains("thread/pendingUndo/updated") && f.contains("\"committed\""))).await;
    let frames2 = conn2.drain_text_until(|fs| fs.iter().any(|f| f.contains("thread/pendingUndo/updated") && f.contains("\"committed\""))).await;
    let has_prompt = |fs: &[String]| {
        fs.iter()
            .filter_map(|f| f.split_once(':'))
            .filter_map(|(_, j)| serde_json::from_str::<serde_json::Value>(j).ok())
            .filter(|v| v["method"] == "thread/pendingUndo/updated" && v.pointer("/params/value/receipt/outcome/kind") == Some(&json!("committed")))
            .any(|v| v.pointer("/params/value/receipt/restoredPrompt").is_some())
    };
    assert!(has_prompt(&frames1), "executing device must receive restoredPrompt in notification");
    assert!(!has_prompt(&frames2), "non-executing device must NOT receive restoredPrompt in notification");

    // `thread/read` from ConnectionId(1) has restoredPrompt; ConnectionId(2) does NOT.
    let Reply::Value(read1) =
        handle.request(UndoTestEnv::request_from(ConnectionId(1), "thread/read", json!({ "threadId": handle.id }), "op-r1")).await.expect("read1")
    else {
        panic!("read returns value");
    };
    let Reply::Value(read2) =
        handle.request(UndoTestEnv::request_from(ConnectionId(2), "thread/read", json!({ "threadId": handle.id }), "op-r2")).await.expect("read2")
    else {
        panic!("read returns value");
    };
    assert!(read1.pointer("/state/pendingUndo/receipt/restoredPrompt").is_some(), "owner thread/read keeps restoredPrompt");
    assert!(read2.pointer("/state/pendingUndo/receipt/restoredPrompt").is_none(), "other device thread/read strips restoredPrompt");
    assert!(read1.pointer("/state/pendingUndo/receipt/cutPosition/afterItemId").is_some(), "owner thread/read carries cutPosition");
    assert!(read2.pointer("/state/pendingUndo/receipt/cutPosition/afterItemId").is_some(), "other device thread/read carries cutPosition");

    // Fresh `thread/snapshot` to a new ConnectionId(3) ("desktop-3") MUST NOT leak restoredPrompt,
    // while a fresh snapshot to ConnectionId(1) ("desktop-1") MUST keep it.
    let conn3 = mixdog_core_api::mock::MockConnection::new(ConnectionId(3), mixdog_core_api::mock::MockLimits::default());
    let Reply::Subscribe(sub3) = handle
        .request(UndoTestEnv::request_from(ConnectionId(3), "thread/resume", json!({ "threadId": handle.id, "window": { "lastItems": 32 } }), "op-res3"))
        .await
        .expect("resume3")
    else {
        panic!("resume subscribes");
    };
    let sub3_id = mixdog_core_api::ids::SubscriptionId::from("sub-dev3");
    let attached3 = mixdog_core_api::feed::subscribe(&sub3.feed, sub3_id.clone(), sub3.window, sub3.resume_from, &conn3).expect("attach3");
    mixdog_core_api::sink::ConnectionSink::send_control_release(&conn3, bytes::Bytes::from_static(b"{}"), attached3.release).expect("release3");
    let snap3 = conn3.drain_text_until(|fs| fs.iter().any(|f| f.contains("thread/snapshot"))).await;
    let snap3_json = snap3
        .iter()
        .filter_map(|f| f.split_once(':'))
        .filter_map(|(_, j)| serde_json::from_str::<serde_json::Value>(j).ok())
        .find(|v| v["method"] == "thread/snapshot")
        .expect("snapshot3");
    assert!(
        snap3_json.pointer("/params/state/pendingUndo/receipt/restoredPrompt").is_none(),
        "snapshot to another device must strip restoredPrompt: {snap3_json}"
    );
    sub3.feed.detach(sub3_id);

    // Another device (`ConnectionId(2)`) starting a turn must NOT destroy the receipt for `ConnectionId(1)`.
    handle
        .request(UndoTestEnv::request_from(
            ConnectionId(2),
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-dev2-turn", "input": { "prompt": "from-dev2", "options": { "clientSubmissionId": "sub-dev2" } } }),
            "op-dev2-turn",
        ))
        .await
        .expect("dev2 turn/start succeeds");
    wait_until(|| idle(&handle) && handle.cell.unacked.load(Ordering::SeqCst) == 0).await;
    let Reply::Value(read1_after_dev2) = handle
        .request(UndoTestEnv::request_from(ConnectionId(1), "thread/read", json!({ "threadId": handle.id }), "op-r1-after"))
        .await
        .expect("read1 after dev2")
    else {
        panic!("read returns value");
    };
    assert!(
        read1_after_dev2.pointer("/state/pendingUndo/receipt/restoredPrompt").is_some(),
        "another device starting a turn must not destroy owning device's restoredPrompt receipt"
    );
    assert!(
        read1_after_dev2.pointer("/state/pendingUndo/receipt/cutPosition").is_none(),
        "starting a turn on another device must clear cutPosition so the transcript marker disappears"
    );

    // Owning device (`ConnectionId(1)`) starting a turn clears the settled receipt.
    handle
        .request(UndoTestEnv::request_from(
            ConnectionId(1),
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-dev1-turn", "input": { "prompt": "from-dev1", "options": { "clientSubmissionId": "sub-dev1" } } }),
            "op-dev1-turn",
        ))
        .await
        .expect("dev1 turn/start succeeds");
    wait_until(|| idle(&handle) && handle.cell.unacked.load(Ordering::SeqCst) == 0).await;
    assert!(handle.cell.view.load_full().state.pending_undo.is_none(), "owning device starting a turn clears settled receipt");

    feed1.detach(sub1_id);
    feed2.detach(sub2_id);
}

// ── 16. Item 10: retry_provenance_read clearing `starting` wakes undo idle waiters ──

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_wakes_when_retry_provenance_read_clears_starting() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;
    env.run_turn(&handle, "t1", "sub-1").await;

    // Run turn 2 that fails so `turn/retryFailed` is eligible (uses `read_retry_provenance` -> `JobDone::RetryProvenance`).
    *env.rig.runs.script.lock().unwrap() = Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            RunOutcome::Failed(super::testing::quota_error(5000))
        })
    });
    handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-t2-fail", "input": { "prompt": "t2-fail", "options": { "clientSubmissionId": "sub-2-fail" } } }),
            "op-t2-fail",
        ))
        .await
        .expect("start failing t2");
    wait_until(|| idle(&handle) && handle.cell.unacked.load(Ordering::SeqCst) == 0).await;
    caught_up(&handle).await;

    // Directly send `UndoStopRunningTurn` right after kicking off `turn/retryFailed`:
    // `retry_provenance_read` clears `starting` and wakes `undo_idle_waiters` (no hang).
    let h_retry = handle.clone();
    let retry_task = tokio::spawn(async move {
        h_retry.request(request("turn/retryFailed", json!({ "threadId": h_retry.id, "opId": "op-retry-failed" }), "op-retry-failed")).await
    });
    // Wait until retryFailed starts or settles, and confirm `UndoStopRunningTurn` settles promptly.
    let (tx, rx) = oneshot::channel();
    handle.inbox.send(super::actor::Inbox::UndoStopRunningTurn { tx }).await.expect("send stop");
    match rx.await.expect("reply").expect("ok") {
        super::undo::UndoRunStop::AlreadyIdle => {}
        super::undo::UndoRunStop::Waiting { settled, .. } => {
            mixdog_rt::time::timeout(Duration::from_secs(5), settled)
                .await
                .expect("undo idle waiter must wake when retry_provenance_read clears starting")
                .expect("channel ok");
        }
    }
    let _ = mixdog_rt::time::timeout(Duration::from_secs(5), retry_task).await.expect("retry task finishes");
}

// ── 17. Item 11: Preview honesty (MissingFingerprint, missing/inherited reasons, ordinals) ──

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_preview_honesty_missing_fingerprint_inherited_missing_and_ordinals() {
    let mut env = UndoTestEnv::new();
    let handle = env.start_thread().await;

    env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
    let sub1 = env.run_turn(&handle, "t1", "sub-1").await;

    env.plan_edits("t2", vec![("b.txt", Some("v2\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    env.plan_edits("t3", vec![("c.txt", Some("v3\n"))]);
    let sub3 = env.run_turn(&handle, "t3", "sub-3").await;

    // 1. Ordinals: previewing from sub1 covers 3 turns with 1-based ordinals 1, 2, 3.
    let clean = env.preview(&handle, &sub1).await;
    assert_eq!(clean.turns.len(), 3);
    assert_eq!(clean.turns.iter().map(|t| t.ordinal).collect::<Vec<_>>(), vec![Some(1), Some(2), Some(3)]);

    // 2. Strip sealed end-image fingerprints (`endState`/`endSha256`/`endSize`/`stepFingerprints`) from sub-2
    //    in `turn-snapshots/changes/<hash>.jsonl` -> MUST report MissingFingerprint, NOT ChangedByUser.
    // 3. Remove sub-3's stored change record from the `.jsonl` -> MUST report RecordMissing on turn 3.
    let changes_dir = env.review_dir.join("turn-snapshots").join("changes");
    let strip_fp = |rec: &mut serde_json::Value| {
        if let Some(files) = rec.get_mut("files").and_then(|v| v.as_array_mut()) {
            for f in files {
                if let Some(obj) = f.as_object_mut() {
                    obj.remove("endState");
                    obj.remove("endSha256");
                    obj.remove("endSize");
                    obj.remove("stepFingerprints");
                }
            }
        }
    };
    let mut stripped = false;
    let mut deleted = false;
    for entry in std::fs::read_dir(&changes_dir).expect("changes dir").flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
            continue;
        }
        let raw = std::fs::read_to_string(&path).expect("read jsonl");
        let lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
        let Some(first_raw) = lines.first() else { continue };
        let Ok(mut base) = serde_json::from_str::<serde_json::Value>(first_raw) else { continue };
        if base.get("sessionId").and_then(|v| v.as_str()) != Some(handle.id.as_str()) {
            continue;
        }
        if let Some(records) = base.get_mut("records").and_then(|v| v.as_array_mut()) {
            let before = records.len();
            records.retain(|r| r.get("checkpointId").and_then(|v| v.as_str()) != Some(sub3.as_str()));
            if records.len() < before {
                deleted = true;
            }
            for r in records.iter_mut() {
                if r.get("checkpointId").and_then(|v| v.as_str()) == Some(sub2.as_str()) {
                    strip_fp(r);
                    stripped = true;
                }
            }
        }
        let mut out_lines = vec![serde_json::to_string(&base).unwrap()];
        for delta_raw in &lines[1..] {
            let Ok(mut delta) = serde_json::from_str::<serde_json::Value>(delta_raw) else { continue };
            let cp = delta.pointer("/put/checkpointId").and_then(|v| v.as_str()).unwrap_or("");
            if cp == sub3 {
                deleted = true;
                continue;
            }
            if cp == sub2 {
                if let Some(put) = delta.get_mut("put") {
                    strip_fp(put);
                    stripped = true;
                }
            }
            out_lines.push(serde_json::to_string(&delta).unwrap());
        }
        std::fs::write(&path, format!("{}\n", out_lines.join("\n"))).expect("write tampered jsonl");
    }
    assert!(stripped, "located and stripped end fingerprints from sub-2 record");
    assert!(deleted, "located and removed sub-3 record");

    // Reopen with a fresh TurnReview store so cached parsed ChangeState reloads from disk.
    let thread_id = handle.id.clone();
    drop(handle);
    let reopened = env.restart_and_reopen(&thread_id).await;

    let honest = env.preview(&reopened, &sub1).await;
    assert_eq!(honest.turns.len(), 3);
    assert_eq!(honest.turns[1].ordinal, Some(2));
    assert_eq!(honest.turns[1].state, Some(UndoFileState::NotRevertable));
    assert_eq!(
        honest.turns[1].reason,
        Some(UndoFileReason::MissingFingerprint),
        "turn without file fingerprints must report MissingFingerprint, not ChangedByUser"
    );
    assert_eq!(honest.turns[1].files[0].reason, Some(UndoFileReason::MissingFingerprint));
    assert_eq!(honest.turns[2].ordinal, Some(3));
    assert_eq!(honest.turns[2].state, Some(UndoFileState::NotRevertable));
    assert_eq!(honest.turns[2].reason, Some(UndoFileReason::RecordMissing), "missing checkpoint must preserve RecordMissing reason");

    // 4. Log-level forked thread (real StoreThreads lineage): ancestor checkpoint reports `Inherited`.
    {
        let tokens = mixdog_rt::testing::tokens();
        let store_dir = tempfile::tempdir().expect("store dir");
        let root = store_dir.path().to_path_buf();
        let sqlite = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &CancellationToken::new(), move |lane| {
            mixdog_store::sqlite::SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
        })
        .expect("lane")
        .await
        .expect("job ran")
        .expect("sqlite");
        let threads = Arc::new(
            super::store::StoreThreads::over_data_dir(
                store_dir.path(),
                sqlite,
                Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()),
                tokens.maintenance_io,
            )
            .await
            .expect("store threads"),
        );
        let encode = |v: serde_json::Value| -> super::seams::CommitRecord {
            let record: mixdog_store::schema::record::Record = serde_json::from_value(v).expect("record");
            let encoded = super::seams::EncodedRecord(mixdog_store::encode::encode_record(record.clone()).expect("encodes"));
            super::seams::CommitRecord { record: Arc::new(record), encoded }
        };
        let base_id = ThreadId::from("thr-honesty-base");
        let heir_id = ThreadId::from("thr-honesty-heir");
        let base_log_id = "4f1c2a9e0b7d3c5a6e8f9012";
        let heir_log_id = "5e2d3b0f1c8e4d6b7f9a0123";
        let base_session = encode(json!({
            "k": "session",
            "v": 2,
            "id": base_id.as_str(),
            "log_id": base_log_id,
            "header": { "inline": { "title": "base", "cwd": env.ws_text } }
        }));
        let base_rows = vec![
            encode(json!({
                "k": "item",
                "iid": "b-u1",
                "turn": "t-b1",
                "role": "user",
                "form": "message",
                "model": true,
                "visible": true,
                "prompt": { "inline": "base prompt" },
                "refs": [],
                "body": {
                    "inline": {
                        "role": "user",
                        "content": "base prompt",
                        "meta": { "transcript": { "messageId": "msg_b_u1", "clientSubmissionId": "base-sub-1", "checkpointId": "base-sub-1" } }
                    }
                }
            })),
            encode(json!({ "k": "run", "rid": "t-b1", "phase": "started", "at": 1 })),
            encode(json!({
                "k": "item",
                "iid": "b-a1",
                "turn": "t-b1",
                "role": "assistant",
                "form": "message",
                "model": true,
                "visible": true,
                "refs": [],
                "body": { "inline": { "role": "assistant", "content": "base reply" } }
            })),
            encode(json!({
                "k": "item",
                "iid": "b-end-1",
                "turn": "t-b1",
                "form": "display",
                "model": false,
                "visible": true,
                "refs": [],
                "body": { "inline": { "kind": "turndone", "status": "done", "checkpointId": "base-sub-1" } }
            })),
            encode(json!({ "k": "run", "rid": "t-b1", "phase": "completed", "at": 2 })),
        ];
        let heir_session = encode(json!({
            "k": "session",
            "v": 2,
            "id": heir_id.as_str(),
            "log_id": heir_log_id,
            "base": { "session": base_id.as_str(), "log_id": base_log_id, "end_ordinal_exclusive": 6 },
            "header": { "inline": { "title": "heir", "cwd": env.ws_text } }
        }));
        let threads_c = threads.clone();
        let base_id_c = base_id.clone();
        let heir_id_c = heir_id.clone();
        mixdog_rt::LaneToken::submit(tokens.durability_io, &CancellationToken::new(), move |lane| {
            let (mut base_log, _) = threads_c.create_log(lane, &base_id_c, &base_session).expect("base log");
            base_log.commit(lane, &base_rows).expect("base rows");
            let (_heir_log, _) = threads_c.create_log(lane, &heir_id_c, &heir_session).expect("heir log");
        })
        .expect("lane")
        .await
        .expect("create forked threads");

        let mut parts = env.rig.deps_parts(threads);
        parts.turn_review = Arc::new(test_review(&env.review_dir));
        let fork_dir = Arc::new(SessionDirectory::new(Arc::new(parts)));
        let heir = fork_dir.open_handle(&heir_id, &CallContext::internal("heir")).await.expect("open heir");
        let heir_preview = env.preview(&heir, "base-sub-1").await;
        assert_eq!(heir_preview.turns[0].ordinal, Some(1));
        assert_eq!(heir_preview.turns[0].state, Some(UndoFileState::NotRevertable));
        assert_eq!(heir_preview.turns[0].reason, Some(UndoFileReason::Inherited), "inherited checkpoint must preserve Inherited reason");
        fork_dir.shutdown().await;
    }
}

// ── 18. Item 15: No RUNNING_TURN_STOP_TIMEOUT; controlled clock + explicit abandon ───

#[tokio::test(flavor = "current_thread")]
async fn undo_stopping_waits_without_timeout_and_abandons_cleanly() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;
    env.run_turn(&handle, "t1", "sub-1").await;

    // Running turn 2 ignores cancel until `release_turn` fires (simulating a slow-stopping turn).
    let (started_tx, started_rx) = oneshot::channel();
    let started_tx = Arc::new(Mutex::new(Some(started_tx)));
    let release_turn = Arc::new(tokio::sync::Notify::new());
    let release_turn_c = release_turn.clone();
    *env.rig.runs.script.lock().unwrap() = Arc::new(move |run| {
        let started_tx = started_tx.clone();
        let release_turn = release_turn_c.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            if let Some(tx) = started_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            release_turn.notified().await;
            RunOutcome::Interrupted
        })
    });

    handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-slow-t2", "input": { "prompt": "t2-slow", "options": { "clientSubmissionId": "sub-slow" } } }),
            "op-slow-t2",
        ))
        .await
        .expect("start slow turn 2");
    mixdog_rt::time::timeout(Duration::from_secs(5), started_rx).await.expect("t2 running").unwrap();

    let preview = env.preview(&handle, "sub-slow").await;
    let h_undo = handle.clone();
    let pos = preview.position.clone();
    let tok = preview.preview_token.clone();
    let undo_task = tokio::spawn(async move {
        h_undo
            .request(request(
                "thread/undo",
                json!({ "threadId": h_undo.id, "position": pos, "previewToken": tok, "mode": "conversationOnly", "opId": "op-wait-abandon" }),
                "op-wait-abandon",
            ))
            .await
    });

    // Wait until undo enters `Stopping`.
    wait_until(|| {
        handle.cell.view.load_full().state.pending_undo.as_ref().is_some_and(|p| p.op_id.as_str() == "op-wait-abandon" && p.phase == PendingUndoPhase::Stopping)
    })
    .await;

    // Advance the controlled clock by an hour: if any timer settled the stop (e.g. a
    // RUNNING_TURN_STOP_TIMEOUT), the pending undo would leave `Stopping` and fail this assertion.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(3600)).await;
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    let still_stopping = handle.cell.view.load_full().state.pending_undo.clone().expect("pending undo after clock advance");
    assert_eq!(still_stopping.phase, PendingUndoPhase::Stopping, "stopping phase must never be settled by a timer");
    assert!(still_stopping.receipt.is_none(), "stopping phase must not gain a timeout receipt");
    assert!(!undo_task.is_finished(), "in-flight undo must keep waiting until turn settles or explicit abandon");
    tokio::time::resume();

    // User's exit is explicit `thread/undo/abandon`: cancels the in-flight stopping wait immediately!
    let abandoned = mixdog_rt::time::timeout(Duration::from_secs(5), env.abandon(&handle, "op-wait-abandon"))
        .await
        .expect("abandon must not hang behind slow-stopping turn")
        .expect("abandon succeeds");
    assert!(matches!(abandoned.outcome, UndoOutcome::Abandoned { ref paths, .. } if paths.is_empty()));
    let pending = handle.cell.view.load_full().state.pending_undo.clone().expect("abandoned receipt");
    assert!(!super::undo::is_blocking(&pending));

    // In-flight `thread/undo` call resolves cleanly (cancelled by abandon), and releasing the turn leaves history uncut.
    let undo_res = mixdog_rt::time::timeout(Duration::from_secs(5), undo_task).await.expect("undo task ends").unwrap();
    assert!(undo_res.is_err(), "in-flight undo cancelled by abandon");
    release_turn.notify_waiters();
    wait_until(|| idle(&handle)).await;
    assert!(rows(&handle).len() >= 3, "conversation stays uncut after abandon");
}

// ── 19. New contract: labeled NeedsAttention jobs & coded TurnReview errors ─

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_contract_attention_job_labels_and_turn_review_error_codes() {
    let env = UndoTestEnv::new();
    let provenance = WorkProvenanceStore::in_memory();
    env.directory.set_provenance(provenance.clone());
    let handle = env.start_thread().await;

    env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;

    env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    // 1. Per-turn change card refusal/conflict codes (TurnReviewErrorCode) beside raw text:
    //    a) user modified file after turn -> ChangedAfterTurn + path
    env.write_ws("a.txt", "user-edit-conflict\n");
    let conflict_err = handle
        .request(request(
            "thread/revertTurnReviewFile",
            json!({ "opId": "op-tr-conflict", "threadId": handle.id, "file": "a.txt", "checkpointId": sub2 }),
            "op-tr-conflict",
        ))
        .await
        .expect_err("modified file must refuse");
    match &conflict_err {
        CoreError::DomainError { domain, code, message, detail } => {
            assert_eq!(domain.as_ref(), "turnReview");
            assert_eq!(code.as_deref(), Some("changedAfterTurn"));
            assert!(message.as_deref().is_some_and(|m| !m.is_empty()));
            assert_eq!(
                detail.as_deref(),
                Some(&mixdog_protocol::DomainErrorDetail::TurnReviewRefused {
                    cause: mixdog_protocol::TurnReviewErrorCode::ChangedAfterTurn,
                    path: Some("a.txt".to_owned()),
                })
            );
        }
        other => panic!("expected DomainError(turnReview/changedAfterTurn), got {other:?}"),
    }

    //    b) file missing on disk -> FileMissing + path
    std::fs::remove_file(env.ws.join("a.txt")).expect("remove a.txt");
    let missing_err = handle
        .request(request(
            "thread/revertTurnReviewFile",
            json!({ "opId": "op-tr-missing", "threadId": handle.id, "file": "a.txt", "checkpointId": sub2 }),
            "op-tr-missing",
        ))
        .await
        .expect_err("missing file must refuse");
    match &missing_err {
        CoreError::DomainError { domain, code, detail, .. } => {
            assert_eq!(domain.as_ref(), "turnReview");
            assert_eq!(code.as_deref(), Some("fileMissing"));
            assert_eq!(
                detail.as_deref(),
                Some(&mixdog_protocol::DomainErrorDetail::TurnReviewRefused {
                    cause: mixdog_protocol::TurnReviewErrorCode::FileMissing,
                    path: Some("a.txt".to_owned()),
                })
            );
        }
        other => panic!("expected DomainError(turnReview/fileMissing), got {other:?}"),
    }

    //    c) file not in turn -> NotInTurn
    let not_in_turn_err = handle
        .request(request(
            "thread/revertTurnReviewFile",
            json!({ "opId": "op-tr-not-in-turn", "threadId": handle.id, "file": "not-in-turn.txt", "checkpointId": sub2 }),
            "op-tr-not-in-turn",
        ))
        .await
        .expect_err("untracked file must refuse");
    match &not_in_turn_err {
        CoreError::DomainError { domain, code, detail, .. } => {
            assert_eq!(domain.as_ref(), "turnReview");
            assert_eq!(code.as_deref(), Some("notInTurn"));
            assert!(matches!(
                detail.as_deref(),
                Some(mixdog_protocol::DomainErrorDetail::TurnReviewRefused { cause: mixdog_protocol::TurnReviewErrorCode::NotInTurn, .. })
            ));
        }
        other => panic!("expected DomainError(turnReview/notInTurn), got {other:?}"),
    }

    //    d) restore clean state, undo once, then undo again -> AlreadyInState
    env.write_ws("a.txt", "v2\n");
    let _ = handle
        .request(request(
            "thread/revertTurnReviewFile",
            json!({ "opId": "op-tr-undo-ok", "threadId": handle.id, "file": "a.txt", "checkpointId": sub2 }),
            "op-tr-undo-ok",
        ))
        .await
        .expect("clean file undo succeeds");
    let already_err = handle
        .request(request(
            "thread/revertTurnReviewFile",
            json!({ "opId": "op-tr-already", "threadId": handle.id, "file": "a.txt", "checkpointId": sub2 }),
            "op-tr-already",
        ))
        .await
        .expect_err("second undo must refuse with AlreadyInState");
    match &already_err {
        CoreError::DomainError { domain, code, detail, .. } => {
            assert_eq!(domain.as_ref(), "turnReview");
            assert_eq!(code.as_deref(), Some("alreadyInState"));
            assert_eq!(
                detail.as_deref(),
                Some(&mixdog_protocol::DomainErrorDetail::TurnReviewRefused {
                    cause: mixdog_protocol::TurnReviewErrorCode::AlreadyInState,
                    path: Some("a.txt".to_owned()),
                })
            );
        }
        other => panic!("expected DomainError(turnReview/alreadyInState), got {other:?}"),
    }

    // 2. NeedsAttention jobs carry human labels & kinds beside ids when background work cannot be stopped.
    let preview = env.preview(&handle, &sub2).await;
    let turn_id = preview.turns[0].turn_id.as_str().to_owned();
    provenance
        .admit(mixdog_core_api::work_provenance::LaunchProvenance {
            task_id: "sh-build-1".to_owned(),
            kind: mixdog_core_api::work_provenance::WorkKind::ShellJob,
            origin_thread: handle.id.as_str().to_owned(),
            turn_id: Some(turn_id.clone()),
            tool_call_id: None,
            parent_task_id: None,
            operation: Some("shell".to_owned()),
            label: Some("npm run build --watch".to_owned()),
            worker_session_id: None,
            worker_turn_id: None,
            queued_id: None,
            owns_worker_session: false,
            promoted: false,
            has_survivors: false,
            host_pid: 0,
            runtime_id: "test-rt".to_owned(),
            state: mixdog_core_api::work_provenance::WorkState::Running,
            admitted_at_ms: 1,
            settled_at_ms: None,
            completion_qid: None,
        })
        .await
        .expect("admit shell provenance");
    provenance
        .admit(mixdog_core_api::work_provenance::LaunchProvenance {
            task_id: "ag-review-1".to_owned(),
            kind: mixdog_core_api::work_provenance::WorkKind::AgentTask,
            origin_thread: handle.id.as_str().to_owned(),
            turn_id: Some(turn_id),
            tool_call_id: None,
            parent_task_id: None,
            operation: Some("spawn".to_owned()),
            label: Some("reviewer-bot".to_owned()),
            worker_session_id: None,
            worker_turn_id: None,
            queued_id: None,
            owns_worker_session: false,
            promoted: false,
            has_survivors: false,
            host_pid: 0,
            runtime_id: "test-rt".to_owned(),
            state: mixdog_core_api::work_provenance::WorkState::Running,
            admitted_at_ms: 2,
            settled_at_ms: None,
            completion_qid: None,
        })
        .await
        .expect("admit agent provenance");

    // No UndoWorkController wired -> undo enters NeedsAttention with labeled jobs!
    let preview_live = env.preview(&handle, &sub2).await;
    let attn = env
        .execute(&handle, &preview_live.position, &preview_live.preview_token, UndoMode::ConversationOnly, "op-attn-labels")
        .await
        .expect("NeedsAttention response");
    match &attn.outcome {
        UndoOutcome::NeedsAttention { reason, job_ids, jobs, .. } => {
            assert_eq!(*reason, UndoAttentionReason::BackgroundWorkNotStopped);
            assert_eq!(job_ids.len(), 2);
            assert_eq!(jobs.len(), 2);
            let sh = jobs.iter().find(|j| j.id == "sh-build-1").expect("shell job");
            assert_eq!(sh.label, "npm run build --watch");
            assert_eq!(sh.kind, Some(UndoWorkKind::ShellJob));
            let ag = jobs.iter().find(|j| j.id == "ag-review-1").expect("agent job");
            assert_eq!(ag.label, "reviewer-bot");
            assert_eq!(ag.kind, Some(UndoWorkKind::AgentTask));
        }
        other => panic!("expected NeedsAttention(BackgroundWorkNotStopped), got {other:?}"),
    }
}

// ── 20. Round-2 independent review regressions (items 1, 7, 10, 11, 12, 16) ──

/// Round-3 item 6 regression: explicit `thread/undo/abandon` when rollback encounters a user-changed
/// file (`SkippedThirdVersion`) must settle `Abandoned { paths }` (unlocking the thread), restore
/// restorable files, leave the user's file untouched, keep conversation uncut, and skip reclaim so
/// the operation directory stays on disk while the workspace is not verified restored.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn abandon_explicit_on_rollback_conflict_settles_abandoned_and_keeps_op_dir() {
    let mut env = UndoTestEnv::new();
    let handle = env.start_thread().await;
    let thread_id = handle.id.clone();

    env.plan_edits("t1", vec![("a.txt", Some("v1\n")), ("b.txt", Some("b1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;

    env.plan_edits("t2", vec![("a.txt", Some("v2\n")), ("b.txt", Some("b2\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    let preview = env.preview(&handle, &sub2).await;
    arm_undo_crash(thread_id.as_str(), "op-abandon-conflict", UndoCrashPoint::AfterFilesInstalledBeforeCut);
    let err = env
        .execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-abandon-conflict")
        .await
        .expect_err("injected crash after files installed");
    clear_undo_crash(thread_id.as_str(), "op-abandon-conflict");
    assert!(err.to_string().contains("injected"));

    // Undo installed v1/b1; before restart, user saves a third version to a.txt.
    assert_eq!(env.read_ws("a.txt").as_deref(), Some("v1\n"));
    env.write_ws("a.txt", "user-third-version\n");

    let reopened = env.restart_and_reopen(&thread_id).await;
    wait_until(|| reopened.cell.view.load_full().state.pending_undo.as_ref().is_some_and(|p| p.phase == PendingUndoPhase::NeedsAttention)).await;
    assert!(env.undo_ops_entries() >= 1, "op dir must remain on disk while NeedsAttention");

    // Explicit abandon must restore b.txt, leave a.txt untouched, settle Abandoned { paths: ["a.txt"] },
    // unlock the thread, and preserve the operation directory on disk.
    let abandoned = env.abandon(&reopened, "op-abandon-conflict").await.expect("abandon settles Abandoned");
    match &abandoned.outcome {
        UndoOutcome::Abandoned { reason, paths, .. } => {
            assert_eq!(*reason, UndoAbandonReason::UserAbandoned);
            assert_eq!(paths, &vec!["a.txt".to_owned()], "unrestored user-changed path must be listed, got {paths:?}");
        }
        other => panic!("explicit abandon on rollback user change must settle Abandoned, got {other:?}"),
    }
    let pending = reopened.cell.view.load_full().state.pending_undo.clone().expect("abandoned receipt must be set");
    assert!(!super::undo::is_blocking(&pending), "explicit abandon must unlock the thread");
    assert_eq!(rows(&reopened).len(), 4, "conversation must remain uncut");
    assert_eq!(env.read_ws("a.txt").as_deref(), Some("user-third-version\n"), "user third version must be preserved");
    assert_eq!(env.read_ws("b.txt").as_deref(), Some("b2\n"), "unchanged touched file b.txt must roll back");
    assert!(env.undo_ops_entries() >= 1, "op directory must NOT be deleted when workspace is not verifiably restored");

    // Thread is unlocked: a new turn starts and completes cleanly.
    env.run_turn(&reopened, "t3", "sub-3").await;
    assert_eq!(rows(&reopened).len(), 6);
}

/// Findings 7 & 11 regression: preview exposes aggregated final per-path classification in `files`
/// (a file edited by turn 2 and reverted per-card on turn 3 is `Revertable` overall) AND reports
/// queued user messages that `undo_commit_cut` will discard (`discardedQueuedMessages`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_preview_aggregates_cross_turn_files_and_reports_discarded_queued_messages() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;

    env.plan_edits("t1", vec![("shared.txt", Some("v1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;

    env.plan_edits("t2", vec![("shared.txt", Some("v2\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    env.plan_edits("t3", vec![("shared.txt", Some("v3\n"))]);
    let sub3 = env.run_turn(&handle, "t3", "sub-3").await;

    // Revert turn 3's change to shared.txt per-card, leaving turn 2's change still applied.
    handle
        .request(request(
            "thread/revertTurnReviewFile",
            json!({ "opId": "op-rev-t3", "threadId": handle.id, "file": "shared.txt", "checkpointId": sub3 }),
            "op-rev-t3",
        ))
        .await
        .expect("per-card revert of t3");

    // Start a slow turn 4 and enqueue two follow-up user messages that fall at/after the cut.
    let (started_tx, started_rx) = oneshot::channel();
    let started_tx = Arc::new(Mutex::new(Some(started_tx)));
    let release_turn = Arc::new(tokio::sync::Notify::new());
    let release_turn_c = release_turn.clone();
    *env.rig.runs.script.lock().unwrap() = Arc::new(move |run| {
        let started_tx = started_tx.clone();
        let release_turn = release_turn_c.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            if let Some(tx) = started_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            release_turn.notified().await;
            RunOutcome::Interrupted
        })
    });
    handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-t4", "input": { "prompt": "t4-running", "options": { "clientSubmissionId": "sub-4" } } }),
            "op-t4",
        ))
        .await
        .expect("start t4");
    mixdog_rt::time::timeout(Duration::from_secs(5), started_rx).await.expect("t4 running").unwrap();

    for (op, text) in [("op-q1", "queued follow-up one"), ("op-q2", "queued follow-up two")] {
        let Reply::Value(v) = handle
            .request(request("turn/start", json!({ "threadId": handle.id, "opId": op, "input": { "prompt": text } }), op))
            .await
            .expect("queue follow-up")
        else {
            panic!("expected value");
        };
        assert_eq!(v["kind"], "queued");
    }

    let preview = env.preview(&handle, &sub2).await;

    // Finding 7: final per-path classification in `preview.files` says `Revertable` (not `AlreadyReverted`).
    assert_eq!(preview.files.len(), 1, "shared.txt must be aggregated once: {:?}", preview.files);
    assert_eq!(preview.files[0].path, "shared.txt");
    assert_eq!(preview.files[0].state, UndoFileState::Revertable);

    // Finding 11: preview reports the queued user messages that undo_commit_cut will discard.
    assert_eq!(preview.discarded_queued_messages.count, 2);
    assert_eq!(preview.discarded_queued_messages.texts, vec!["queued follow-up one", "queued follow-up two"]);

    release_turn.notify_waiters();
}

/// Finding 10 regression: `revertedFiles` counts only files actually reverted (excluding a no-op
/// path created in turn 2 and deleted in turn 3).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_reverted_files_excludes_noop_paths() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;

    env.plan_edits("t1", vec![("real.txt", Some("v1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;

    env.plan_edits("t2", vec![("real.txt", Some("v2\n")), ("temp.txt", Some("ephemeral\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    env.plan_edits("t3", vec![("temp.txt", None)]);
    env.run_turn(&handle, "t3", "sub-3").await;

    let preview = env.preview(&handle, &sub2).await;
    let resp = env.execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-count-noop").await.expect("undo commits");
    assert_eq!(resp.outcome, UndoOutcome::Committed);
    assert_eq!(resp.reverted_files, 1, "only real.txt was reverted; temp.txt was a no-op");
    assert_eq!(env.read_ws("real.txt").as_deref(), Some("v1\n"));
    assert!(env.read_ws("temp.txt").is_none());
}

/// Finding 12 regression: every `UndoIneligibleReason` maps to its own distinct closed
/// `UndoIneligibleCode` (both `code` and `DomainErrorDetail::UndoIneligible`), rather than sharing
/// one generic error code distinguished only by message text.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_ineligible_reasons_map_to_distinct_closed_codes() {
    use super::window::UndoIneligibleReason;
    use mixdog_protocol::DomainErrorDetail;
    use mixdog_protocol::UndoIneligibleCode;

    let tid = ThreadId::from("t-ineligible");
    assert!(matches!(super::undo::ineligible_error(&tid, "m-missing", UndoIneligibleReason::NotFound), CoreError::ItemNotFound { .. }));

    let cases = [
        (UndoIneligibleReason::PendingQueue, UndoIneligibleCode::PendingQueue),
        (UndoIneligibleReason::NotUserPrompt, UndoIneligibleCode::NotUserPrompt),
        (UndoIneligibleReason::NoLiveOccurrence, UndoIneligibleCode::NoLiveOccurrence),
        (UndoIneligibleReason::NotTurnStart, UndoIneligibleCode::NotTurnStart),
        (UndoIneligibleReason::MidTurnSteer, UndoIneligibleCode::MidTurnSteer),
        (UndoIneligibleReason::SyntheticGitRequest, UndoIneligibleCode::SyntheticGitRequest),
        (UndoIneligibleReason::RoomRow, UndoIneligibleCode::RoomRow),
        (UndoIneligibleReason::Wake, UndoIneligibleCode::Wake),
        (UndoIneligibleReason::AgentAuthored, UndoIneligibleCode::AgentAuthored),
        (UndoIneligibleReason::Synthetic, UndoIneligibleCode::Synthetic),
    ];
    let mut seen_codes = std::collections::HashSet::new();
    for (reason, expected) in cases {
        let err = super::undo::ineligible_error(&tid, "m-1", reason);
        match err {
            CoreError::DomainError { domain, code, detail, .. } => {
                assert_eq!(domain.as_ref(), "session");
                assert_eq!(code.as_deref(), Some(expected.as_str()));
                assert_eq!(detail.as_deref(), Some(&DomainErrorDetail::UndoIneligible { reason: expected }));
                assert!(seen_codes.insert(expected.as_str().to_owned()), "duplicate code for {expected:?}");
            }
            other => panic!("expected DomainError for {expected:?}, got {other:?}"),
        }
    }
    assert_eq!(seen_codes.len(), 10);

    // End-to-end wire check: previewing an assistant row returns `NotUserPrompt`.
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;
    env.run_turn(&handle, "hello", "sub-1").await;
    let assistant_id = handle
        .cell
        .view
        .load_full()
        .items
        .iter()
        .find_map(|i| match i.as_ref() {
            ThreadItem::AgentMessage { id, .. } => Some(id.as_str().to_owned()),
            _ => None,
        })
        .expect("assistant message");
    let err = handle
        .request(request("thread/undo/preview", json!({ "threadId": handle.id, "position": assistant_id }), "op-prev-bad"))
        .await
        .expect_err("assistant row is ineligible");
    assert!(matches!(
        err,
        CoreError::DomainError {
            code: Some(ref c),
            detail: Some(ref d),
            ..
        } if c.as_ref() == "undoTargetNotUserPrompt"
            && **d == DomainErrorDetail::UndoIneligible { reason: UndoIneligibleCode::NotUserPrompt }
    ));
}

/// Finding 16 regression: explicit `thread/undo/abandon` during `Stopping` AFTER a manifest was
/// already written to disk (before `Prepared` is persisted) must reclaim the operation directory
/// instead of leaking it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_abandon_during_stopping_after_manifest_write_does_not_leak_op_dir() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;

    env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;

    env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    // The process dies with `Stopping` durable; the manifest is then on disk before `Prepared` is.
    let thread_id = handle.id.clone();
    let preview = env.preview(&handle, &sub2).await;
    arm_undo_crash(thread_id.as_str(), "op-stop-leak", UndoCrashPoint::AfterStoppingPersisted);
    let _ = env
        .execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-stop-leak")
        .await
        .expect_err("injected crash after Stopping persisted");
    clear_undo_crash(thread_id.as_str(), "op-stop-leak");
    handle
        .deps
        .turn_review
        .prepare_undo_to_point(mixdog_core_api::turn_review::UndoToPointPrepareRequest {
            operation_id: "op-stop-leak".to_owned(),
            session_id: handle.id.as_str().to_owned(),
            checkpoints: vec![mixdog_core_api::turn_review::UndoToPointCheckpoint { checkpoint_id: sub2.clone(), owner_session_id: None }],
            worktree_root: Some(plain_path(&env.ws)),
            force_all_modified: false,
            force_paths: Vec::new(),
        })
        .await
        .expect("prepare manifest on disk during Stopping");
    assert_eq!(env.undo_ops_entries(), 1, "op dir exists on disk before explicit abandon");

    let abandoned = env.abandon(&handle, "op-stop-leak").await.expect("explicit abandon succeeds");
    assert!(matches!(abandoned.outcome, UndoOutcome::Abandoned { reason: UndoAbandonReason::UserAbandoned, .. }));
    assert_eq!(env.undo_ops_entries(), 0, "explicit abandon during Stopping must reclaim the op dir without leaking it");
    assert_eq!(env.read_ws("a.txt").as_deref(), Some("v2\n"), "nothing was installed");
}

// ── 21. Round-3 independent review regressions (items 1, 3, 4, 5, 6, 8) ────

fn find_first_op_dir(review_dir: &std::path::Path) -> std::path::PathBuf {
    let ops = review_dir.join("turn-snapshots").join("undo-ops");
    std::fs::read_dir(&ops).expect("read undo-ops dir").filter_map(Result::ok).map(|e| e.path()).find(|p| p.is_dir()).expect("at least one op dir")
}

/// Round-3 item 1 regression: retry after `ManifestMissing` must never reset `files_prepared` or
/// downgrade to "never prepared", and a subsequent explicit abandon must still stay in
/// `NeedsAttention(ManifestMissing)` rather than clearing an unverified workspace.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retry_after_manifest_missing_never_downgrades_to_never_prepared() {
    let mut env = UndoTestEnv::new();
    let handle = env.start_thread().await;
    let thread_id = handle.id.clone();

    env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;
    env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    let preview = env.preview(&handle, &sub2).await;
    arm_undo_crash(thread_id.as_str(), "op-manifest-gone", UndoCrashPoint::AfterFilesInstalledBeforeCut);
    let _ = env
        .execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-manifest-gone")
        .await
        .expect_err("injected crash after files installed");
    clear_undo_crash(thread_id.as_str(), "op-manifest-gone");
    assert_eq!(env.read_ws("a.txt").as_deref(), Some("v1\n"), "workspace already installed v1");

    // Remove manifest.json to simulate lost/deleted manifest while workspace is half-installed.
    let op_dir = find_first_op_dir(&env.review_dir);
    std::fs::remove_file(op_dir.join("manifest.json")).expect("remove manifest.json");

    let reopened = env.restart_and_reopen(&thread_id).await;
    wait_until(|| reopened.cell.view.load_full().state.pending_undo.as_ref().is_some_and(|p| p.phase == PendingUndoPhase::NeedsAttention)).await;

    // Tokenless retry must stay NeedsAttention(ManifestMissing) and must NOT reset files_prepared.
    let retry_reply = reopened
        .request(request("thread/undo", json!({ "threadId": thread_id, "opId": "op-manifest-gone" }), "op-manifest-gone"))
        .await
        .expect("retry returns NeedsAttention");
    let Reply::Value(val) = retry_reply else { panic!("expected value reply") };
    let retry_resp: ThreadUndoResponse = serde_json::from_value(val).expect("ThreadUndoResponse");
    assert!(
        matches!(retry_resp.outcome, UndoOutcome::NeedsAttention { reason: UndoAttentionReason::ManifestMissing, .. }),
        "retry after manifestMissing must stay NeedsAttention(ManifestMissing), got {retry_resp:?}"
    );

    // Subsequent abandon must STILL see files_prepared and stay NeedsAttention(ManifestMissing).
    let abandon_resp = env.abandon(&reopened, "op-manifest-gone").await.expect("abandon returns NeedsAttention");
    assert!(
        matches!(abandon_resp.outcome, UndoOutcome::NeedsAttention { reason: UndoAttentionReason::ManifestMissing, .. }),
        "abandon after manifestMissing retry must stay NeedsAttention(ManifestMissing), got {abandon_resp:?}"
    );
    let pending = reopened.cell.view.load_full().state.pending_undo.clone().expect("pendingUndo stays blocking");
    assert_eq!(pending.phase, PendingUndoPhase::NeedsAttention);
    assert!(super::undo::is_blocking(&pending));
}

/// Round-3 item 3 regression: a net-zero path (created then deleted across the removed turns) must
/// NOT be treated as `Desired` / proof that installation started; crashing in `Prepared` abandons
/// instead of resuming forward.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_crash_with_noop_path_abandons_instead_of_resuming_forward() {
    let mut env = UndoTestEnv::new();
    let handle = env.start_thread().await;
    let thread_id = handle.id.clone();

    env.plan_edits("t1", vec![("real.txt", Some("v1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;

    env.plan_edits("t2", vec![("real.txt", Some("v2\n")), ("ephemeral.txt", Some("temp\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    env.plan_edits("t3", vec![("ephemeral.txt", None)]);
    env.run_turn(&handle, "t3", "sub-3").await;
    assert_eq!(env.read_ws("ephemeral.txt"), None);
    assert_eq!(env.read_ws("real.txt").as_deref(), Some("v2\n"));

    let preview = env.preview(&handle, &sub2).await;
    arm_undo_crash(thread_id.as_str(), "op-noop-prepared", UndoCrashPoint::AfterPreparedPersisted);
    let _ = env
        .execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-noop-prepared")
        .await
        .expect_err("injected crash after Prepared");
    clear_undo_crash(thread_id.as_str(), "op-noop-prepared");

    drop(handle);
    let reopened = env.restart_and_reopen(&thread_id).await;
    wait_until(|| reopened.cell.view.load_full().state.pending_undo.as_ref().and_then(|p| p.receipt.as_ref()).is_some()).await;

    let receipt = reopened.cell.view.load_full().state.pending_undo.as_ref().unwrap().receipt.clone().unwrap();
    assert!(
        matches!(receipt.outcome, UndoOutcome::Abandoned { reason: UndoAbandonReason::InterruptedBeforeApply, .. }),
        "Prepared crash with net-zero path must abandon, not resume forward: {receipt:?}"
    );
    assert_eq!(env.read_ws("real.txt").as_deref(), Some("v2\n"), "real.txt must remain untouched");
    assert_eq!(rows(&reopened).len(), 6, "conversation must remain uncut");
}

struct ReclaimGate {
    op_id: String,
    entered: tokio::sync::oneshot::Sender<()>,
    release: tokio::sync::oneshot::Receiver<()>,
    outcome: mixdog_core_api::turn_review::UndoReclaimOutcome,
}

struct DelegatingTurnReview {
    inner: Arc<dyn mixdog_core_api::turn_review::TurnReviewApi>,
    before_prepare: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    before_reclaim: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    reclaim_gate: Mutex<Option<ReclaimGate>>,
    override_install: Mutex<Option<mixdog_core_api::turn_review::UndoToPointError>>,
    override_rollback: Mutex<Option<mixdog_core_api::turn_review::UndoToPointError>>,
}

impl DelegatingTurnReview {
    fn new(inner: Arc<dyn mixdog_core_api::turn_review::TurnReviewApi>) -> Self {
        Self {
            inner,
            before_prepare: Mutex::new(None),
            before_reclaim: Mutex::new(None),
            reclaim_gate: Mutex::new(None),
            override_install: Mutex::new(None),
            override_rollback: Mutex::new(None),
        }
    }
}

#[async_trait::async_trait]
impl mixdog_core_api::turn_review::TurnReviewApi for DelegatingTurnReview {
    async fn record_call(&self, call_id: &str, session_id: &str, base_path: &str, changes: Vec<CallChange>) {
        self.inner.record_call(call_id, session_id, base_path, changes).await;
    }
    async fn record_call_with_modes(
        &self,
        call_id: &str,
        session_id: &str,
        base_path: &str,
        changes: Vec<(CallChange, mixdog_core_api::turn_review::CallChangeModes)>,
    ) {
        self.inner.record_call_with_modes(call_id, session_id, base_path, changes).await;
    }
    async fn record_tool_changes(&self, session_id: &str, base_path: &str, changes: Vec<CallChange>) {
        self.inner.record_tool_changes(session_id, base_path, changes).await;
    }
    async fn record_tool_changes_with_modes(
        &self,
        session_id: &str,
        base_path: &str,
        changes: Vec<(CallChange, mixdog_core_api::turn_review::CallChangeModes)>,
    ) {
        self.inner.record_tool_changes_with_modes(session_id, base_path, changes).await;
    }
    fn take_call_diff(&self, call_id: &str) -> Option<String> {
        self.inner.take_call_diff(call_id)
    }
    fn note_change(&self, paths: Option<&[String]>) {
        self.inner.note_change(paths);
    }
    fn on_review_changed(&self, listener: mixdog_core_api::turn_review::ReviewChanged) -> mixdog_core_api::turn_review::ReviewUnsubscribe {
        self.inner.on_review_changed(listener)
    }
    async fn begin_turn(
        &self,
        worktree: &str,
        session_id: &str,
        open: mixdog_core_api::turn_review::TurnOpen,
    ) -> Option<mixdog_core_api::turn_review::TurnToken> {
        self.inner.begin_turn(worktree, session_id, open).await
    }
    fn close_turn(&self, session_id: &str, checkpoint_id: &str) {
        self.inner.close_turn(session_id, checkpoint_id);
    }
    async fn complete_turn(&self, session_id: &str, expected: Option<&mixdog_core_api::turn_review::TurnToken>) -> bool {
        self.inner.complete_turn(session_id, expected).await
    }
    fn begin_agent_review(
        &self,
        owner_session_id: &str,
        child_session_id: &str,
        agent: &str,
        tag: &str,
    ) -> Option<Box<dyn mixdog_core_api::turn_review::AgentReview>> {
        self.inner.begin_agent_review(owner_session_id, child_session_id, agent, tag)
    }
    fn forget_session(&self, session_id: &str) {
        self.inner.forget_session(session_id);
    }
    async fn turn_review_diff(&self, worktree: &str, session_id: &str, read: mixdog_core_api::turn_review::ReviewRead) -> mixdog_core_api::turn_review::Reply {
        self.inner.turn_review_diff(worktree, session_id, read).await
    }
    async fn turn_review_file_patch(&self, worktree: &str, session_id: &str, file: &str) -> mixdog_core_api::turn_review::Reply {
        self.inner.turn_review_file_patch(worktree, session_id, file).await
    }
    async fn session_review_diff(&self, worktree: &str, session_id: &str) -> mixdog_core_api::turn_review::Reply {
        self.inner.session_review_diff(worktree, session_id).await
    }
    async fn session_review_file_patch(&self, worktree: &str, session_id: &str, file: &str, old_path: &str) -> mixdog_core_api::turn_review::Reply {
        self.inner.session_review_file_patch(worktree, session_id, file, old_path).await
    }
    async fn revert_turn_review(
        &self,
        worktree: &str,
        session_id: &str,
        checkpoint_id: &str,
    ) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
        self.inner.revert_turn_review(worktree, session_id, checkpoint_id).await
    }
    async fn revert_turn_review_file(
        &self,
        worktree: &str,
        session_id: &str,
        file: &str,
        checkpoint_id: &str,
    ) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
        self.inner.revert_turn_review_file(worktree, session_id, file, checkpoint_id).await
    }
    async fn turn_changes(
        &self,
        session_id: &str,
        read: mixdog_core_api::turn_review::ChangesRead,
    ) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
        self.inner.turn_changes(session_id, read).await
    }
    async fn revert_turn_changes(
        &self,
        session_id: &str,
        checkpoint_id: &str,
        file: Option<&str>,
        revision: f64,
    ) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
        self.inner.revert_turn_changes(session_id, checkpoint_id, file, revision).await
    }
    async fn reapply_turn_changes(
        &self,
        session_id: &str,
        checkpoint_id: &str,
        file: Option<&str>,
        revision: f64,
    ) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
        self.inner.reapply_turn_changes(session_id, checkpoint_id, file, revision).await
    }
    async fn clear_change_history(&self, session_id: &str) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
        self.inner.clear_change_history(session_id).await
    }
    async fn preview_undo_to_point(
        &self,
        request: mixdog_core_api::turn_review::UndoToPointPreviewRequest,
    ) -> Result<mixdog_core_api::turn_review::UndoToPointPreview, mixdog_core_api::turn_review::UndoToPointError> {
        self.inner.preview_undo_to_point(request).await
    }
    async fn prepare_undo_to_point(
        &self,
        request: mixdog_core_api::turn_review::UndoToPointPrepareRequest,
    ) -> Result<mixdog_core_api::turn_review::UndoPrepared, mixdog_core_api::turn_review::UndoToPointError> {
        if let Some(cb) = self.before_prepare.lock().unwrap().take() {
            cb();
        }
        self.inner.prepare_undo_to_point(request).await
    }
    async fn install_undo_to_point(
        &self,
        session_id: &str,
        operation_id: &str,
    ) -> Result<mixdog_core_api::turn_review::UndoInstallOutcome, mixdog_core_api::turn_review::UndoToPointError> {
        if let Some(err) = self.override_install.lock().unwrap().take() {
            return Err(err);
        }
        self.inner.install_undo_to_point(session_id, operation_id).await
    }
    async fn rollback_undo_to_point(
        &self,
        session_id: &str,
        operation_id: &str,
    ) -> Result<mixdog_core_api::turn_review::UndoRollbackOutcome, mixdog_core_api::turn_review::UndoToPointError> {
        if let Some(err) = self.override_rollback.lock().unwrap().take() {
            return Err(err);
        }
        self.inner.rollback_undo_to_point(session_id, operation_id).await
    }
    async fn classify_undo_to_point(
        &self,
        session_id: &str,
        operation_id: &str,
    ) -> Result<mixdog_core_api::turn_review::UndoClassification, mixdog_core_api::turn_review::UndoToPointError> {
        self.inner.classify_undo_to_point(session_id, operation_id).await
    }
    async fn resume_undo_to_point(
        &self,
        session_id: &str,
        operation_id: &str,
    ) -> Result<mixdog_core_api::turn_review::UndoInstallOutcome, mixdog_core_api::turn_review::UndoToPointError> {
        self.inner.resume_undo_to_point(session_id, operation_id).await
    }
    async fn reclaim_undo_to_point(
        &self,
        session_id: &str,
        operation_id: &str,
        target: mixdog_core_api::turn_review::UndoReclaimTarget,
    ) -> Result<mixdog_core_api::turn_review::UndoReclaimOutcome, mixdog_core_api::turn_review::UndoToPointError> {
        let gate = {
            let mut slot = self.reclaim_gate.lock().unwrap();
            if slot.as_ref().is_some_and(|g| g.op_id == operation_id) { slot.take() } else { None }
        };
        if let Some(gate) = gate {
            let _ = gate.entered.send(());
            let _ = gate.release.await;
            return Ok(gate.outcome);
        }
        if let Some(cb) = self.before_reclaim.lock().unwrap().take() {
            cb();
        }
        self.inner.reclaim_undo_to_point(session_id, operation_id, target).await
    }
}

/// Round-3 item 4 regression: when reclaim declines to delete because the workspace is not verified
/// settled, BOTH (A) settled-receipt recovery after `AfterCutBeforeReclaim` and (B) the commit
/// caller itself must surface `NeedsAttention` to the client, not `Committed`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reclaim_declined_surfaces_needs_attention_not_committed() {
    // Part A: settled-receipt recovery after `AfterCutBeforeReclaim`.
    {
        let mut env = UndoTestEnv::new();
        let handle = env.start_thread().await;
        let thread_id = handle.id.clone();

        env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
        env.run_turn(&handle, "t1", "sub-1").await;
        env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
        let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

        let preview = env.preview(&handle, &sub2).await;
        arm_undo_crash(thread_id.as_str(), "op-reclaim-recover", UndoCrashPoint::AfterCutBeforeReclaim);
        let _ = env
            .execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-reclaim-recover")
            .await
            .expect_err("injected crash before reclaim");
        clear_undo_crash(thread_id.as_str(), "op-reclaim-recover");
        assert_eq!(env.undo_ops_entries(), 1);

        // Tamper workspace before reopen so reclaim declines to delete op dir.
        env.write_ws("a.txt", "unverified-tamper\n");
        drop(handle);
        let reopened = env.restart_and_reopen(&thread_id).await;
        wait_until(|| reopened.cell.view.load_full().state.pending_undo.as_ref().is_some_and(|p| p.phase == PendingUndoPhase::NeedsAttention)).await;
        let pending = reopened.cell.view.load_full().state.pending_undo.clone().expect("pendingUndo");
        assert!(super::undo::is_blocking(&pending));
        assert!(matches!(
            pending.receipt.as_ref().map(|r| &r.outcome),
            Some(UndoOutcome::NeedsAttention { reason: UndoAttentionReason::UnexpectedFileState, paths, .. })
                if paths.iter().any(|p| p == "a.txt")
        ));
        assert_eq!(env.undo_ops_entries(), 1, "op dir must stay when reclaim declined");
    }

    // Part B: commit caller (`run_install_and_commit`) when workspace becomes unsettled before reclaim.
    {
        let mut env = UndoTestEnv::new();
        let ws_a = env.ws.join("a.txt");
        let wrapper = Arc::new(DelegatingTurnReview::new(Arc::new(test_review(&env.review_dir))));
        let mut parts = env.rig.deps_parts(env.rig.store.clone());
        parts.turn_review = wrapper.clone();
        env.directory = Arc::new(SessionDirectory::new(Arc::new(parts)));

        let handle = env.start_thread().await;
        env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
        env.run_turn(&handle, "t1", "sub-1").await;
        env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
        let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

        let preview = env.preview(&handle, &sub2).await;
        *wrapper.before_reclaim.lock().unwrap() = Some(Box::new(move || {
            std::fs::write(&ws_a, "tampered-before-reclaim\n").unwrap();
        }));
        let resp = env
            .execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-reclaim-commit")
            .await
            .expect("execute returns NeedsAttention");
        assert!(
            matches!(
                resp.outcome,
                UndoOutcome::NeedsAttention { reason: UndoAttentionReason::UnexpectedFileState, ref paths, .. }
                    if paths.iter().any(|p| p == "a.txt")
            ),
            "declined reclaim on commit must return NeedsAttention, not Committed: {resp:?}"
        );
        assert_eq!(env.undo_ops_entries(), 1, "op dir must stay when reclaim declined");
    }
}

/// Round-3 items 5, 6 (rollback I/O error), and 8 regressions:
/// - Execute reports ALL distinct refusal causes with affected paths (not collapsed, not first-only).
/// - Unsupported atomic rename (`UnsafeReplacement`) at session boundary maps to
///   `UndoAttentionReason::UnsafeReplacement` with `refusals`, not `FileConflict`.
/// - Rollback I/O error on explicit abandon stays `NeedsAttention(OperationalError)`.
/// - `undoPending`, `undoNotPending`, `undoAlreadyCut` carry closed `DomainErrorDetail::UndoError`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refusal_codes_session_boundary_rollback_io_and_closed_undo_error_codes() {
    use mixdog_protocol::DomainErrorDetail;
    use mixdog_protocol::UndoErrorCode;

    // 1. Multiple distinct refusal causes on execute (ChangedByUser + BinaryOrOversized) kept separate.
    {
        let env = UndoTestEnv::new();
        let handle = env.start_thread().await;

        env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
        env.run_turn(&handle, "t1", "sub-1").await;

        // Turn 2 edits a.txt (normal) and records an omitted/binary file b.bin.
        env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
        let sub2 = env.run_turn(&handle, "t2", "sub-2").await;
        // Manually append an omitted-content file to turn 2's review? Simpler: preview while clean,
        // or edit a.txt AND create an omitted change in turn 3 so both turns are in the undo scope.
        let ws_bin = env.ws.join("b.bin");
        std::fs::write(&ws_bin, b"\x00\x01\x02\x03").unwrap();
        let ws_text = env.ws_text.clone();
        let bin_path = plain_path(&ws_bin);
        *env.rig.runs.script.lock().unwrap() = Arc::new(move |run| {
            let ws_text = ws_text.clone();
            let bin_path = bin_path.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                run.review.start(&ws_text);
                let _ = run.review.ready().await;
                run.review
                    .api()
                    .record_tool_changes(
                        run.thread.as_str(),
                        &ws_text,
                        vec![CallChange {
                            path: bin_path,
                            new_path: None,
                            before: ReviewContent::Absent,
                            after: ReviewContent::Omitted { size: 4, reason: None },
                        }],
                    )
                    .await;
                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from(format!("a-{}", run.turn)),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body: json!({ "text": "re: t3" }),
                        prompt: None,
                    })
                    .await
                    .expect("commit");
                RunOutcome::Completed(Default::default())
            })
        });
        env.run_turn(&handle, "t3", "sub-3").await;

        // User modifies a.txt on disk -> now we have TWO distinct refusal causes: ChangedByUser (a.txt)
        // AND BinaryOrOversized (b.bin).
        env.write_ws("a.txt", "user-edit\n");
        let preview = env.preview(&handle, &sub2).await;
        let resp = env
            .execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-multi-refusal")
            .await
            .expect("execute returns Abandoned with all refusals");
        match &resp.outcome {
            UndoOutcome::Abandoned { refusals, paths, .. } => {
                assert!(
                    refusals.iter().any(|r| r.reason == UndoFileReason::ChangedByUser && r.paths.iter().any(|p| p == "a.txt")),
                    "must include ChangedByUser for a.txt: {refusals:?}"
                );
                assert!(
                    refusals.iter().any(|r| r.reason == UndoFileReason::BinaryOrOversized && r.paths.iter().any(|p| p == "b.bin")),
                    "must include BinaryOrOversized for b.bin: {refusals:?}"
                );
                assert!(paths.iter().any(|p| p == "a.txt") && paths.iter().any(|p| p == "b.bin"), "all affected paths must be reported: {paths:?}");
            }
            other => panic!("expected Abandoned with all refusals, got {other:?}"),
        }

        // Closed UndoErrorCode::UndoNotPending on unknown opId.
        let not_pending = env.abandon(&handle, "op-never-existed").await.expect_err("unknown opId must fail");
        assert!(
            matches!(
                not_pending,
                CoreError::DomainError {
                    code: Some(ref c),
                    detail: Some(ref d),
                    ..
                } if c.as_ref() == "undoNotPending" && matches!(d.as_ref(), DomainErrorDetail::UndoError { reason: UndoErrorCode::UndoNotPending })
            ),
            "expected structured UndoError(UndoNotPending), got {not_pending:?}"
        );
    }

    // 2. Session boundary: UnsafeReplacement (unsupported atomic rename) -> NeedsAttention(UnsafeReplacement),
    //    NOT FileConflict; rollback I/O error stays NeedsAttention(OperationalError); undoPending carries UndoErrorCode.
    {
        let mut env = UndoTestEnv::new();
        let wrapper = Arc::new(DelegatingTurnReview::new(Arc::new(test_review(&env.review_dir))));
        let mut parts = env.rig.deps_parts(env.rig.store.clone());
        parts.turn_review = wrapper.clone();
        env.directory = Arc::new(SessionDirectory::new(Arc::new(parts)));

        let handle = env.start_thread().await;
        env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
        env.run_turn(&handle, "t1", "sub-1").await;
        env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
        let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

        let preview = env.preview(&handle, &sub2).await;
        *wrapper.override_install.lock().unwrap() = Some(mixdog_core_api::turn_review::UndoToPointError::Refused {
            refusals: vec![mixdog_core_api::turn_review::UndoToPointRefusal {
                checkpoint_id: String::new(),
                path: Some("a.txt".into()),
                reason: mixdog_core_api::turn_review::UndoToPointRefusalReason::UnsafeReplacement,
                detail: "atomic no-replace rename unsupported on a.txt".into(),
            }],
        });

        let resp = env
            .execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-unsafe-rename")
            .await
            .expect("returns NeedsAttention");
        match &resp.outcome {
            UndoOutcome::NeedsAttention { reason, paths, refusals, .. } => {
                assert_eq!(*reason, UndoAttentionReason::UnsafeReplacement, "must not collapse to FileConflict");
                assert_eq!(paths, &vec!["a.txt".to_owned()]);
                assert!(
                    refusals.iter().any(|r| r.reason == UndoFileReason::UnsafeReplacement && r.paths == vec!["a.txt".to_owned()]),
                    "wire refusals must carry UnsafeReplacement + path: {refusals:?}"
                );
            }
            other => panic!("expected NeedsAttention(UnsafeReplacement), got {other:?}"),
        }

        // While NeedsAttention, turn/start fails with closed DomainErrorDetail::UndoError(UndoPending).
        let blocked = handle
            .request(request("turn/start", json!({ "threadId": handle.id, "opId": "op-blocked", "input": { "prompt": "hi" } }), "op-blocked"))
            .await
            .expect_err("turn/start must be blocked");
        assert!(
            matches!(
                blocked,
                CoreError::DomainError {
                    code: Some(ref c),
                    detail: Some(ref d),
                    ..
                } if c.as_ref() == "undoPending" && matches!(d.as_ref(), DomainErrorDetail::UndoError { reason: UndoErrorCode::UndoPending })
            ),
            "expected structured UndoError(UndoPending), got {blocked:?}"
        );

        // Rollback I/O error on explicit abandon must stay NeedsAttention(OperationalError) (blocking).
        *wrapper.override_rollback.lock().unwrap() =
            Some(mixdog_core_api::turn_review::UndoToPointError::Io { detail: "simulated EIO during rollback".into() });
        let rb_io = env.abandon(&handle, "op-unsafe-rename").await.expect("abandon returns NeedsAttention on I/O error");
        assert!(
            matches!(rb_io.outcome, UndoOutcome::NeedsAttention { reason: UndoAttentionReason::OperationalError, .. }),
            "rollback I/O error must stay NeedsAttention(OperationalError), got {rb_io:?}"
        );
        let pending = handle.cell.view.load_full().state.pending_undo.clone().expect("pendingUndo stays blocking");
        assert_eq!(pending.phase, PendingUndoPhase::NeedsAttention);
        assert!(super::undo::is_blocking(&pending));
    }
}

// ── 22. Defects 1, 2, 3, 5, 8 reproductions ────────────────────────────────

struct FailingSessionLog {
    inner: Box<dyn super::seams::SessionLog>,
    fail_rewind_commit_once: Arc<AtomicBool>,
}

impl super::seams::SessionLog for FailingSessionLog {
    fn commit(
        &mut self,
        lane: &mixdog_rt::InLane<mixdog_rt::DurabilityIo>,
        batch: &[super::seams::CommitRecord],
    ) -> Result<Vec<u64>, super::seams::BarrierError> {
        let has_rewind = batch.iter().any(|c| matches!(c.record.as_ref(), mixdog_store::schema::record::Record::Rewind(_)));
        if has_rewind && self.fail_rewind_commit_once.swap(false, Ordering::SeqCst) {
            return Err(super::seams::BarrierError::failed("injected-rewind-save-failure"));
        }
        self.inner.commit(lane, batch)
    }
    fn retry(&mut self, lane: &mixdog_rt::InLane<mixdog_rt::DurabilityIo>) -> Result<(), super::seams::BarrierError> {
        self.inner.retry(lane)
    }
    fn redact(&mut self, lane: &mixdog_rt::InLane<mixdog_rt::DurabilityIo>) {
        self.inner.redact(lane);
    }
    fn retire(self: Box<Self>, lane: &mixdog_rt::InLane<mixdog_rt::DurabilityIo>) -> futures::future::BoxFuture<'static, Result<(), String>> {
        self.inner.retire(lane)
    }
}

struct FailingUndoStore {
    inner: Arc<super::testing::MemStore>,
    fail_history_rows: AtomicBool,
    fail_committed_op: AtomicBool,
    fail_undo_history: AtomicBool,
    fail_rewind_commit_once: Arc<AtomicBool>,
}

impl FailingUndoStore {
    fn new(inner: Arc<super::testing::MemStore>) -> Self {
        Self {
            inner,
            fail_history_rows: AtomicBool::new(false),
            fail_committed_op: AtomicBool::new(false),
            fail_undo_history: AtomicBool::new(false),
            fail_rewind_commit_once: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl ThreadStore for FailingUndoStore {
    fn read_head(&self, lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>, id: &ThreadId) -> Result<super::seams::HeadRead, CoreError> {
        self.inner.read_head(lane, id)
    }
    fn read_header(&self, lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>, id: &ThreadId) -> Result<mixdog_store::schema::record::Header, CoreError> {
        self.inner.read_header(lane, id)
    }
    fn read_header_fields(
        &self,
        lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>,
        id: &ThreadId,
        fields: &'static [&'static str],
    ) -> Result<Option<mixdog_store::schema::record::Header>, CoreError> {
        self.inner.read_header_fields(lane, id, fields)
    }
    fn listed_rows(
        &self,
        lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>,
        ids: &[ThreadId],
        fields: &[&str],
    ) -> Result<Vec<Option<Option<mixdog_store::schema::record::Header>>>, CoreError> {
        self.inner.listed_rows(lane, ids, fields)
    }
    fn retain(&self, id: &ThreadId) {
        self.inner.retain(id);
    }
    fn forget(&self, id: &ThreadId) {
        self.inner.forget(id);
    }
    fn read_log_id(&self, lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>, id: &ThreadId) -> Result<String, CoreError> {
        self.inner.read_log_id(lane, id)
    }
    fn read_window(
        &self,
        lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>,
        id: &ThreadId,
        head: &super::seams::HeadRead,
    ) -> Result<super::seams::WindowRead, CoreError> {
        self.inner.read_window(lane, id, head)
    }
    fn decode(
        &self,
        lane: &mixdog_rt::InLane<mixdog_rt::CpuInteractive>,
        id: &ThreadId,
        head: super::seams::HeadRead,
        window: super::seams::WindowRead,
    ) -> Result<super::seams::OpenedLog, CoreError> {
        self.inner.decode(lane, id, head, window)
    }
    fn user_rows(&self, lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>, id: &ThreadId) -> Result<Vec<mixdog_store::schema::record::ItemRecord>, CoreError> {
        self.inner.user_rows(lane, id)
    }
    fn history_rows(
        &self,
        lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>,
        id: &ThreadId,
    ) -> Result<(u64, Vec<mixdog_store::schema::record::ItemRecord>), CoreError> {
        if self.fail_history_rows.load(Ordering::SeqCst) {
            return Err(CoreError::Internal { incident_id: "injected history_rows failure".into() });
        }
        self.inner.history_rows(lane, id)
    }
    fn undo_history(&self, lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>, id: &ThreadId, shown: &str) -> Result<super::seams::StoredUndoRead, CoreError> {
        if self.fail_undo_history.load(Ordering::SeqCst) {
            return Err(CoreError::Internal { incident_id: "injected undo_history failure".into() });
        }
        self.inner.undo_history(lane, id, shown)
    }
    fn thread_op(&self, lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>, id: &ThreadId, op: &str) -> Result<Option<super::seams::StoredOp>, CoreError> {
        self.inner.thread_op(lane, id, op)
    }
    fn committed_op(&self, lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>, id: &ThreadId, op: &str) -> Result<Option<super::seams::StoredOp>, CoreError> {
        if self.fail_committed_op.load(Ordering::SeqCst) {
            return Err(CoreError::Internal { incident_id: "injected committed_op failure".into() });
        }
        self.inner.committed_op(lane, id, op)
    }
    fn submission(&self, lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>, id: &ThreadId, submission: &str) -> Result<Option<serde_json::Value>, CoreError> {
        self.inner.submission(lane, id, submission)
    }
    fn fenced_ops(&self, lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>, id: &ThreadId) -> Result<Vec<String>, CoreError> {
        self.inner.fenced_ops(lane, id)
    }
    fn history_row(
        &self,
        lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>,
        id: &ThreadId,
        iid: &str,
    ) -> Result<Option<(u64, mixdog_store::schema::record::ItemRecord)>, CoreError> {
        self.inner.history_row(lane, id, iid)
    }
    fn rewind_targets(
        &self,
        lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>,
        id: &ThreadId,
        before: Option<u64>,
        limit: usize,
    ) -> Result<(u64, Vec<mixdog_store::sqlite::rewind::RewindTarget>), CoreError> {
        self.inner.rewind_targets(lane, id, before, limit)
    }
    fn rewind_target(
        &self,
        lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>,
        id: &ThreadId,
        shown: &str,
    ) -> Result<Option<super::seams::StoredRewind>, CoreError> {
        self.inner.rewind_target(lane, id, shown)
    }
    fn compaction_entry(
        &self,
        lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>,
        id: &ThreadId,
        iid: &str,
    ) -> Result<Option<mixdog_store::sqlite::CompactionEntry>, CoreError> {
        self.inner.compaction_entry(lane, id, iid)
    }
    fn context_io(
        &self,
        lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>,
        id: &ThreadId,
        read: Option<super::seams::ContextRead>,
    ) -> Result<super::seams::ContextRead, CoreError> {
        self.inner.context_io(lane, id, read)
    }
    fn context_len(&self, lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>, id: &ThreadId) -> Result<usize, CoreError> {
        self.inner.context_len(lane, id)
    }
    fn context_from_io(&self, lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>, id: &ThreadId, skip: usize) -> Result<super::seams::ContextRead, CoreError> {
        self.inner.context_from_io(lane, id, skip)
    }
    fn session_meta(&self, id: &ThreadId) -> Pin<Box<dyn std::future::Future<Output = Result<Option<super::seams::SessionMeta>, CoreError>> + Send>> {
        self.inner.session_meta(id)
    }
    fn archived_agent_parents(&self, child: &ThreadId) -> Pin<Box<dyn std::future::Future<Output = Result<Vec<ThreadId>, CoreError>> + Send>> {
        self.inner.archived_agent_parents(child)
    }
    fn purge_deleted(&self) -> Pin<Box<dyn std::future::Future<Output = Result<Vec<String>, CoreError>> + Send>> {
        self.inner.purge_deleted()
    }
    fn rewritten(&self, id: &ThreadId) -> Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        self.inner.rewritten(id)
    }
    fn copies_of(&self, id: &ThreadId) -> Pin<Box<dyn std::future::Future<Output = Result<super::seams::OffloadCopies, CoreError>> + Send>> {
        self.inner.copies_of(id)
    }
    fn record_offload_scan(
        &self,
        session: &str,
        ordinal: i64,
        sources: Vec<String>,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<(), CoreError>> + Send>> {
        self.inner.record_offload_scan(session, ordinal, sources)
    }
    fn context_cpu(
        &self,
        lane: &mixdog_rt::InLane<mixdog_rt::CpuInteractive>,
        read: super::seams::ContextRead,
    ) -> Result<super::seams::ContextStep, CoreError> {
        self.inner.context_cpu(lane, read)
    }
    fn history_page(
        &self,
        lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>,
        id: &ThreadId,
        ask: &super::seams::PageAsk,
        ctl: &super::read_trace::ReadCtl,
    ) -> Result<super::seams::PageRead, CoreError> {
        self.inner.history_page(lane, id, ask, ctl)
    }
    fn history_tail_decor(
        &self,
        lane: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>,
        id: &ThreadId,
        records: usize,
    ) -> Result<(u64, Vec<mixdog_store::schema::record::ItemRecord>, Vec<super::seams::RowDecor>, bool), CoreError> {
        self.inner.history_tail_decor(lane, id, records)
    }
    fn open_log(
        &self,
        lane: &mixdog_rt::InLane<mixdog_rt::DurabilityIo>,
        id: &ThreadId,
        at: super::seams::AppendPosition,
    ) -> Result<Box<dyn super::seams::SessionLog>, super::seams::BarrierError> {
        let inner = self.inner.open_log(lane, id, at)?;
        Ok(Box::new(FailingSessionLog { inner, fail_rewind_commit_once: self.fail_rewind_commit_once.clone() }))
    }
    fn create_log(
        &self,
        lane: &mixdog_rt::InLane<mixdog_rt::DurabilityIo>,
        id: &ThreadId,
        session: &super::seams::CommitRecord,
    ) -> Result<(Box<dyn super::seams::SessionLog>, u64), super::seams::BarrierError> {
        let (inner, end) = self.inner.create_log(lane, id, session)?;
        Ok((Box::new(FailingSessionLog { inner, fail_rewind_commit_once: self.fail_rewind_commit_once.clone() }), end))
    }
    fn draft_write(&self, lane: &mixdog_rt::InLane<mixdog_rt::DurabilityIo>, id: &ThreadId, write: &super::turn_draft::DraftWrite) -> Result<(), CoreError> {
        self.inner.draft_write(lane, id, write)
    }
    fn unheld(&self, id: &ThreadId) -> Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        self.inner.unheld(id)
    }
}

/// Defect 1: after conversation cut, a failed settle leaves `NeedsAttention` with `conversation_cut=true`
/// where retry re-lands in `NeedsAttention` (file modified, corrupt manifest, or substituted root).
/// Calling abandon must unlock while keeping the conversation cut, accepting workspace bytes,
/// keeping the op dir on disk, and listing unreverted files.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repro_defect1_post_cut_needs_attention_has_unlock_exit_keeping_cut_and_op_dir() {
    let mut env = UndoTestEnv::new();
    let handle = env.start_thread().await;
    let thread_id = handle.id.clone();

    env.plan_edits("t1", vec![("a.txt", Some("a-v1\n")), ("b.txt", Some("b-v1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;
    env.plan_edits("t2", vec![("a.txt", Some("a-v2\n")), ("b.txt", Some("b-v2\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    let preview = env.preview(&handle, &sub2).await;
    arm_undo_crash(thread_id.as_str(), "op-post-cut-lock", UndoCrashPoint::AfterCutBeforeReclaim);
    let _ = env
        .execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-post-cut-lock")
        .await
        .expect_err("injected crash after cut before reclaim");
    clear_undo_crash(thread_id.as_str(), "op-post-cut-lock");

    // Mutate b.txt to third-version bytes after the cut before restart reclaim runs.
    env.write_ws("b.txt", "b-third-version\n");
    assert_eq!(env.undo_ops_entries(), 1, "op dir must still exist before reclaim");

    drop(handle);
    let reopened = env.restart_and_reopen(&thread_id).await;
    wait_until(|| reopened.cell.view.load_full().state.pending_undo.as_ref().is_some_and(|p| p.phase == PendingUndoPhase::NeedsAttention)).await;

    // Retry re-lands in NeedsAttention because b.txt has other bytes.
    let retry_reply = reopened
        .request(request("thread/undo", json!({ "threadId": thread_id, "opId": "op-post-cut-lock" }), "op-post-cut-lock"))
        .await
        .expect("retry returns NeedsAttention");
    let Reply::Value(val) = retry_reply else { panic!("expected value") };
    let retry_resp: ThreadUndoResponse = serde_json::from_value(val).unwrap();
    assert!(matches!(retry_resp.outcome, UndoOutcome::NeedsAttention { .. }), "retry must stay NeedsAttention: {retry_resp:?}");

    // Exit via abandon: keeps conversation cut, accepts workspace as-is, keeps op dir, unlocks.
    let exit = env.abandon(&reopened, "op-post-cut-lock").await.expect("post-cut NeedsAttention must have an unlock exit instead of UndoAlreadyCut");
    assert_eq!(exit.outcome, UndoOutcome::Committed, "conversation remains cut: {exit:?}");
    assert_eq!(exit.unreverted_paths, vec!["b.txt".to_owned()], "must list files left unreverted: {exit:?}");
    assert_eq!(env.read_ws("a.txt").as_deref(), Some("a-v1\n"), "a.txt stays reverted");
    assert_eq!(env.read_ws("b.txt").as_deref(), Some("b-third-version\n"), "b.txt workspace bytes accepted untouched");
    assert_eq!(env.undo_ops_entries(), 1, "op dir must be preserved on disk");
    assert_eq!(rows(&reopened).len(), 2, "conversation stays cut to turn 1");

    let pending = reopened.cell.view.load_full().state.pending_undo.clone().expect("settled receipt");
    assert!(!super::undo::is_blocking(&pending), "thread must be unlocked");

    // New turn and delete are both unblocked after exit; restart must also keep op dir and stay unlocked.
    drop(reopened);
    let reopened2 = env.restart_and_reopen(&thread_id).await;
    caught_up(&reopened2).await;
    assert_eq!(env.undo_ops_entries(), 1, "restart must keep preserved op dir");
    let deleted = reopened2.request(request("thread/delete", json!({ "threadId": thread_id, "opId": "op-del-post-cut" }), "op-del-post-cut")).await;
    assert!(deleted.is_ok(), "thread/delete must succeed after unlock exit, got {deleted:?}");
}

/// Defect 2: a message queued after preview opened must invalidate the preview token, and queued
/// Goal entries cancelled at commit must appear in the preview's `discardedQueuedMessages`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repro_defect2_preview_token_covers_queue_and_includes_goal_entries() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;
    let thread_id = handle.id.clone();

    env.run_turn(&handle, "t1", "sub-1").await;

    // Start turn 2 and hold it running so we can preview and enqueue messages.
    let (started_tx, started_rx) = oneshot::channel::<()>();
    let started_tx = Arc::new(Mutex::new(Some(started_tx)));
    *env.rig.runs.script.lock().unwrap() = Arc::new(move |run| {
        let started_tx = started_tx.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            if let Some(tx) = started_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            run.cancel.cancelled().await;
            RunOutcome::Interrupted
        })
    });
    handle
        .request(request(
            "turn/start",
            json!({ "threadId": thread_id, "opId": "op-t2", "input": { "prompt": "t2-running", "options": { "clientSubmissionId": "sub-2" } } }),
            "op-t2",
        ))
        .await
        .expect("start t2");
    mixdog_rt::time::timeout(Duration::from_secs(5), started_rx).await.expect("t2 started").unwrap();

    // Open preview before any message is queued.
    let preview_before = env.preview(&handle, "sub-2").await;
    assert_eq!(preview_before.discarded_queued_messages.count, 0);

    // Queue a user follow-up AFTER preview opened (while t2 is running, a normal turn/start queues).
    let Reply::Value(queued_val) = handle
        .request(request("turn/start", json!({ "threadId": thread_id, "opId": "op-q-late", "input": { "prompt": "queued after preview" } }), "op-q-late"))
        .await
        .expect("queue follow-up")
    else {
        panic!("expected queued value");
    };
    assert_eq!(queued_val["kind"], "queued");
    caught_up(&handle).await;

    // Executing with the stale preview token must return ScopeChanged rather than silently discarding it.
    let stale_exec = env
        .execute(&handle, &preview_before.position, &preview_before.preview_token, UndoMode::ConversationOnly, "op-stale-q")
        .await
        .expect("execute returns ScopeChanged");
    assert_eq!(stale_exec.outcome, UndoOutcome::ScopeChanged, "queueing a message after preview must invalidate previewToken, got {stale_exec:?}");
    assert_eq!(handle.cell.queue.load().len(), 1, "queued message must not be silently discarded");

    // Re-preview after the queued user follow-up, then enqueue a real Goal closeout entry while t2 is running.
    let preview_after_user = env.preview(&handle, "sub-2").await;
    assert_eq!(preview_after_user.discarded_queued_messages.count, 1);

    let make_goal = |status: &str, remaining_ms: u64| {
        let serde_json::Value::Object(obj) = json!({
            "id": "goal-1",
            "sessionId": thread_id,
            "objective": "Ship it",
            "title": "Ship it",
            "status": status,
            "warningRevision": 0,
            "remainingMs": remaining_ms,
            "timeLimitMs": 600_000,
            "timeUsedMs": 1,
            "turnCount": 1,
        }) else {
            unreachable!()
        };
        obj
    };
    handle.inbox.send(super::actor::Inbox::GoalChanged(Some(make_goal("active", 60_000)))).await.expect("send active goal");
    handle.inbox.send(super::actor::Inbox::GoalChanged(Some(make_goal("duration_reached", 0)))).await.expect("send duration_reached goal");
    caught_up(&handle).await;

    // Executing with the pre-goal preview token must return ScopeChanged (goal entry is in the preview token).
    let stale_after_goal = env
        .execute(&handle, &preview_after_user.position, &preview_after_user.preview_token, UndoMode::ConversationOnly, "op-stale-goal-q")
        .await
        .expect("execute returns ScopeChanged");
    assert_eq!(
        stale_after_goal.outcome,
        UndoOutcome::ScopeChanged,
        "queueing a goal entry after preview must invalidate previewToken, got {stale_after_goal:?}"
    );

    let preview_with_goal = env.preview(&handle, "sub-2").await;
    assert_eq!(
        preview_with_goal.discarded_queued_messages.count, 2,
        "preview must report both queued user message and queued goal entry that commit discards: {:?}",
        preview_with_goal.discarded_queued_messages
    );

    // Committing with the fresh preview token succeeds and discards both queued entries.
    let committed = env
        .execute(&handle, &preview_with_goal.position, &preview_with_goal.preview_token, UndoMode::ConversationOnly, "op-commit-with-goal-q")
        .await
        .expect("commit with fresh preview token");
    assert_eq!(committed.outcome, UndoOutcome::Committed);
    caught_up(&handle).await;
    assert!(handle.cell.queue.load().is_empty(), "commit must discard the previewed queued user and goal entries");
}

/// Defect 3: preview while a turn is running must leave `conversationAndFiles` choice available
/// because execute stops the running turn and seals its review before preparing files.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repro_defect3_preview_allows_conversation_and_files_while_turn_runs() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;
    let thread_id = handle.id.clone();

    env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;

    let (started_tx, started_rx) = oneshot::channel::<()>();
    let started_tx = Arc::new(Mutex::new(Some(started_tx)));
    let ws = env.ws.clone();
    let ws_text = env.ws_text.clone();
    *env.rig.runs.script.lock().unwrap() = Arc::new(move |run| {
        let started_tx = started_tx.clone();
        let ws = ws.clone();
        let ws_text = ws_text.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.review.start(&ws_text);
            let _ = run.review.ready().await;
            let full = ws.join("a.txt");
            let before = std::fs::read(&full).ok().map_or(ReviewContent::Absent, ReviewContent::bytes);
            std::fs::write(&full, "v2\n").unwrap();
            run.review
                .api()
                .record_tool_changes_with_modes(
                    run.thread.as_str(),
                    &ws_text,
                    vec![(
                        CallChange { path: plain_path(&full), new_path: None, before, after: ReviewContent::bytes(b"v2\n".to_vec()) },
                        mixdog_core_api::turn_review::CallChangeModes { before_mode: Some(0o644), after_mode: Some(0o644), created_dirs: Vec::new() },
                    )],
                )
                .await;
            if let Some(tx) = started_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            run.cancel.cancelled().await;
            RunOutcome::Interrupted
        })
    });

    handle
        .request(request(
            "turn/start",
            json!({ "threadId": thread_id, "opId": "op-t2-run", "input": { "prompt": "t2-running", "options": { "clientSubmissionId": "sub-2" } } }),
            "op-t2-run",
        ))
        .await
        .expect("start running turn");
    mixdog_rt::time::timeout(Duration::from_secs(5), started_rx).await.expect("t2 started").unwrap();

    let preview = env.preview(&handle, "sub-2").await;
    let files_choice = preview.choices.iter().find(|c| c.mode == UndoMode::ConversationAndFiles).expect("files choice present");
    assert!(files_choice.available, "conversationAndFiles choice must be available while a turn is running, got {files_choice:?}");
}

/// Defect 5: if checking whether the conversation was already cut fails on a store error,
/// explicit abandon must stay in `NeedsAttention` instead of swallowing the error as `false`
/// and rolling back workspace files.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repro_defect5_abandon_stays_in_needs_attention_on_cut_check_error() {
    let mut env = UndoTestEnv::new();
    let failing_store = Arc::new(FailingUndoStore::new(env.rig.store.clone()));
    let mut parts = env.rig.deps_parts(failing_store.clone());
    parts.turn_review = Arc::new(test_review(&env.review_dir));
    env.directory = Arc::new(SessionDirectory::new(Arc::new(parts)));

    let handle = env.start_thread().await;
    let thread_id = handle.id.clone();

    env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;
    env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    // Land in NeedsAttention with files already installed (a.txt = v1) and conversation_cut = false.
    let preview = env.preview(&handle, &sub2).await;
    arm_undo_crash(thread_id.as_str(), "op-cut-check-err", UndoCrashPoint::AfterFilesInstalledBeforeCut);
    let _ = env
        .execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-cut-check-err")
        .await
        .expect_err("crash before cut");
    clear_undo_crash(thread_id.as_str(), "op-cut-check-err");
    assert_eq!(env.read_ws("a.txt").as_deref(), Some("v1\n"));

    // Move to NeedsAttention by restarting with a third-version file, then put v1 back? Simpler:
    // fail undo_history/committed_op during abandon from NeedsAttention.
    // Put thread in NeedsAttention by injecting a RootChanged via restart? No: modify a.txt -> restart -> NeedsAttention, then restore v1.
    env.write_ws("a.txt", "third\n");
    drop(handle);
    let mut parts2 = env.rig.deps_parts(failing_store.clone());
    parts2.turn_review = Arc::new(test_review(&env.review_dir));
    env.directory = Arc::new(SessionDirectory::new(Arc::new(parts2)));
    let reopened = env.directory.open_handle(&thread_id, &CallContext::internal("test")).await.expect("reopen");
    wait_until(|| reopened.cell.view.load_full().state.pending_undo.as_ref().is_some_and(|p| p.phase == PendingUndoPhase::NeedsAttention)).await;
    // Restore desired bytes on disk so rollback WOULD roll back v1 -> v2 if abandon wrongly proceeds.
    env.write_ws("a.txt", "v1\n");

    failing_store.fail_undo_history.store(true, Ordering::SeqCst);
    failing_store.fail_committed_op.store(true, Ordering::SeqCst);

    let resp = env.abandon(&reopened, "op-cut-check-err").await.expect("abandon returns NeedsAttention on store error");
    assert!(
        matches!(resp.outcome, UndoOutcome::NeedsAttention { reason: UndoAttentionReason::OperationalError, .. }),
        "store error while checking cut state must stay NeedsAttention, got {resp:?}"
    );
    assert_eq!(env.read_ws("a.txt").as_deref(), Some("v1\n"), "must not roll back files when cut state check fails");
}

/// Defect 8: a failed history read during a `turndone` amend must be reported as an error, not success.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repro_defect8_turn_end_amend_reports_history_read_error() {
    let mut env = UndoTestEnv::new();
    let failing_store = Arc::new(FailingUndoStore::new(env.rig.store.clone()));
    let mut parts = env.rig.deps_parts(failing_store.clone());
    parts.turn_review = Arc::new(test_review(&env.review_dir));
    env.directory = Arc::new(SessionDirectory::new(Arc::new(parts)));

    let handle = env.start_thread().await;
    env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;

    failing_store.fail_history_rows.store(true, Ordering::SeqCst);
    let res = handle.request(request("thread/clearSessionChangeHistory", json!({ "threadId": handle.id }), "op-clear-err")).await;
    assert!(res.is_err(), "failed history read during turn-end amend must report an error, not Ok: {res:?}");
}

/// Defect 4: `UnsupportedFilesystem` refusal from turn-review maps to its own choice, file,
/// abandon, and attention reason codes rather than `UnsafeReplacement` / `SomeFilesNotRevertable`.
#[test]
fn defect4_unsupported_filesystem_maps_to_distinct_wire_reasons() {
    use mixdog_core_api::turn_review::UndoToPointError;
    use mixdog_core_api::turn_review::UndoToPointRefusal;
    use mixdog_core_api::turn_review::UndoToPointRefusalReason;

    let refusal = UndoToPointRefusal {
        checkpoint_id: "cp-1".into(),
        path: Some("a.txt".into()),
        reason: UndoToPointRefusalReason::UnsupportedFilesystem,
        detail: "filesystem overlayfs is unsupported".into(),
    };
    let (abandon_reason, _, _, wire_refusals) = super::undo::abandon_reason_for_refusals_for_test(&[refusal.clone()]);
    assert_eq!(abandon_reason, UndoAbandonReason::UnsupportedFilesystem);
    assert_eq!(wire_refusals.len(), 1);
    assert_eq!(wire_refusals[0].reason, UndoFileReason::UnsupportedFilesystem);

    let (attn_reason, _, attn_refusals, _) = super::undo::attention_for_error_for_test(&UndoToPointError::Refused { refusals: vec![refusal] });
    assert_eq!(attn_reason, UndoAttentionReason::UnsupportedFilesystem);
    assert_eq!(attn_refusals[0].reason, UndoFileReason::UnsupportedFilesystem);
}

/// Review finding 1: when `commit_cut_and_receipt` fails recoverably (`NotApplied`), the durable
/// `NeedsAttention` state must NOT claim `conversation_cut = true`. Abandon from that state must
/// take the pre-cut rollback path (`Abandoned`, conversation stays uncut, files restored), and
/// retry from that state must actually write `Record::Rewind` instead of passing `skip_rewind=true`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_finding1_failed_rewind_save_does_not_mark_conversation_cut() {
    // Subcase A: failed Rewind save -> NeedsAttention -> abandon rolls back files and leaves conversation uncut.
    {
        let mut env = UndoTestEnv::new();
        let failing_store = Arc::new(FailingUndoStore::new(env.rig.store.clone()));
        let mut parts = env.rig.deps_parts(failing_store.clone());
        parts.turn_review = Arc::new(test_review(&env.review_dir));
        env.directory = Arc::new(SessionDirectory::new(Arc::new(parts)));

        let handle = env.start_thread().await;
        let thread_id = handle.id.clone();

        env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
        env.run_turn(&handle, "t1", "sub-1").await;
        env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
        let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

        let preview = env.preview(&handle, &sub2).await;
        failing_store.fail_rewind_commit_once.store(true, Ordering::SeqCst);

        let resp = env
            .execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-rewind-fail-abandon")
            .await
            .expect("failed rewind save transitions to NeedsAttention");
        assert!(
            matches!(resp.outcome, UndoOutcome::NeedsAttention { reason: UndoAttentionReason::OperationalError, .. }),
            "expected OperationalError NeedsAttention after failed Rewind commit, got {resp:?}"
        );
        assert_eq!(rows(&handle).len(), 4, "conversation must still be uncut after rolled-back Rewind unit");
        let store_for_read = env.rig.store.clone();
        let tid_for_read = thread_id.clone();
        let header = mixdog_core_base::support::on_lane_wait(mixdog_rt::testing::tokens().interactive_io, &mixdog_rt::CancellationToken::new(), move |lane| {
            store_for_read.read_header(lane, &tid_for_read)
        })
        .await
        .expect("lane wait")
        .expect("read header");
        let durable = super::undo::pending_undo_from_header(&header).expect("pendingUndo durable");
        assert!(!durable.conversation_cut, "durable header must not claim conversation_cut when Rewind rolled back");

        let abandoned = env.abandon(&handle, "op-rewind-fail-abandon").await.expect("pre-cut abandon succeeds");
        assert!(
            matches!(abandoned.outcome, UndoOutcome::Abandoned { .. }),
            "abandon after failed Rewind commit must settle Abandoned, not post-cut Committed: {abandoned:?}"
        );
        assert_eq!(env.read_ws("a.txt").as_deref(), Some("v2\n"), "pre-cut abandon must roll back installed file");
        assert_eq!(rows(&handle).len(), 4, "conversation stays uncut after abandon");
    }

    // Subcase B: failed Rewind save -> NeedsAttention -> retry must actually commit Rewind (not skip_rewind=true).
    {
        let mut env = UndoTestEnv::new();
        let failing_store = Arc::new(FailingUndoStore::new(env.rig.store.clone()));
        let mut parts = env.rig.deps_parts(failing_store.clone());
        parts.turn_review = Arc::new(test_review(&env.review_dir));
        env.directory = Arc::new(SessionDirectory::new(Arc::new(parts)));

        let handle = env.start_thread().await;
        let thread_id = handle.id.clone();

        env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
        env.run_turn(&handle, "t1", "sub-1").await;
        env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
        let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

        let preview = env.preview(&handle, &sub2).await;
        failing_store.fail_rewind_commit_once.store(true, Ordering::SeqCst);

        let resp = env
            .execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-rewind-fail-retry")
            .await
            .expect("failed rewind save transitions to NeedsAttention");
        assert!(
            matches!(resp.outcome, UndoOutcome::NeedsAttention { reason: UndoAttentionReason::OperationalError, .. }),
            "expected OperationalError NeedsAttention, got {resp:?}"
        );
        assert_eq!(rows(&handle).len(), 4, "conversation must still be uncut before retry");

        let retry_reply = handle
            .request(request("thread/undo", json!({ "threadId": thread_id, "opId": "op-rewind-fail-retry" }), "op-rewind-fail-retry"))
            .await
            .expect("retry succeeds");
        let Reply::Value(val) = retry_reply else { panic!("expected value") };
        let retried: ThreadUndoResponse = serde_json::from_value(val).unwrap();
        assert_eq!(retried.outcome, UndoOutcome::Committed, "retry must commit undo: {retried:?}");
        assert_eq!(rows(&handle).len(), 2, "retry must actually cut the conversation rather than skipping Rewind");
        assert_eq!(env.read_ws("a.txt").as_deref(), Some("v1\n"), "file remains reverted");
    }
}

/// Review finding 2: post-cut unlock when classification fails (corrupt/missing manifest) must
/// report `files_state_unknown = true`, `reverted_files = 0`, and every covered path in
/// `unreverted_paths`; when classification succeeds, net-zero (`NoOp`) paths are settled without
/// being counted in `reverted_files` or listed in `unreverted_paths`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_finding2_post_cut_unlock_unknown_state_and_noop_count() {
    // Subcase A: corrupt manifest after cut -> NeedsAttention(ManifestCorrupt) with empty receipt paths -> unlock reports unknown state + all affected paths.
    {
        let mut env = UndoTestEnv::new();
        let handle = env.start_thread().await;
        let thread_id = handle.id.clone();

        env.plan_edits("t1", vec![("a.txt", Some("a-v1\n")), ("b.txt", Some("b-v1\n"))]);
        env.run_turn(&handle, "t1", "sub-1").await;
        env.plan_edits("t2", vec![("a.txt", Some("a-v2\n")), ("b.txt", Some("b-v2\n"))]);
        let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

        let preview = env.preview(&handle, &sub2).await;
        arm_undo_crash(thread_id.as_str(), "op-corrupt-unlock", UndoCrashPoint::AfterCutBeforeReclaim);
        let _ = env
            .execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-corrupt-unlock")
            .await
            .expect_err("injected crash after cut before reclaim");
        clear_undo_crash(thread_id.as_str(), "op-corrupt-unlock");

        let op_dir = find_first_op_dir(&env.review_dir);
        std::fs::write(op_dir.join("manifest.json"), b"{corrupt json").expect("corrupt manifest");

        drop(handle);
        let reopened = env.restart_and_reopen(&thread_id).await;
        wait_until(|| reopened.cell.view.load_full().state.pending_undo.as_ref().is_some_and(|p| p.phase == PendingUndoPhase::NeedsAttention)).await;

        let exit = env.abandon(&reopened, "op-corrupt-unlock").await.expect("post-cut unlock succeeds");
        assert_eq!(exit.outcome, UndoOutcome::Committed, "conversation remains cut: {exit:?}");
        assert!(exit.files_state_unknown, "unknown classification must set files_state_unknown: {exit:?}");
        assert_eq!(exit.reverted_files, 0, "must not claim reverted count when classification failed: {exit:?}");
        assert_eq!(exit.unreverted_paths, vec!["a.txt".to_owned(), "b.txt".to_owned()], "must name every covered file when classification failed: {exit:?}");
        assert_eq!(env.undo_ops_entries(), 1, "op dir must remain preserved on disk");
    }

    // Subcase B: net-zero (NoOp) path must not be counted in reverted_files or listed in unreverted_paths.
    {
        let mut env = UndoTestEnv::new();
        let handle = env.start_thread().await;
        let thread_id = handle.id.clone();

        env.plan_edits("t1", vec![("a.txt", Some("a-v1\n")), ("b.txt", Some("b-v1\n")), ("noop.txt", Some("same\n"))]);
        env.run_turn(&handle, "t1", "sub-1").await;
        env.plan_edits("t2", vec![("a.txt", Some("a-v2\n")), ("b.txt", Some("b-v2\n")), ("noop.txt", Some("temp\n"))]);
        let sub2 = env.run_turn(&handle, "t2", "sub-2").await;
        env.plan_edits("t3", vec![("noop.txt", Some("same\n"))]);
        env.run_turn(&handle, "t3", "sub-3").await;

        let preview = env.preview(&handle, &sub2).await;
        arm_undo_crash(thread_id.as_str(), "op-noop-unlock", UndoCrashPoint::AfterCutBeforeReclaim);
        let _ = env
            .execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-noop-unlock")
            .await
            .expect_err("injected crash after cut before reclaim");
        clear_undo_crash(thread_id.as_str(), "op-noop-unlock");

        env.write_ws("b.txt", "b-third-version\n");
        drop(handle);
        let reopened = env.restart_and_reopen(&thread_id).await;
        wait_until(|| reopened.cell.view.load_full().state.pending_undo.as_ref().is_some_and(|p| p.phase == PendingUndoPhase::NeedsAttention)).await;

        let exit = env.abandon(&reopened, "op-noop-unlock").await.expect("post-cut unlock succeeds");
        assert_eq!(exit.outcome, UndoOutcome::Committed, "conversation remains cut: {exit:?}");
        assert!(!exit.files_state_unknown, "valid classification must not set files_state_unknown: {exit:?}");
        assert_eq!(exit.reverted_files, 1, "only a.txt (Desired) counts as reverted, not noop.txt (NoOp): {exit:?}");
        assert_eq!(exit.unreverted_paths, vec!["b.txt".to_owned()], "only b.txt is unreverted: {exit:?}");
    }
}

// ── In-flight tool write drain across undo stop vs ordinary Stop ────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_waits_for_in_flight_tool_write_before_prepare() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;

    env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;
    env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    // Turn 3 spawns a detached tool write tracked on `run.signal` that stays open across the stop
    // even though the turn itself returns `RunOutcome::Interrupted` immediately on cancel (mirroring
    // `mixdog-agent`'s detached `"agent.batch.cancelled"` task).
    let write_started = Arc::new(tokio::sync::Notify::new());
    let release_write = Arc::new(tokio::sync::Notify::new());
    let ws_a = env.ws.join("a.txt");
    let ws_text = env.ws_text.clone();
    let write_started_run = write_started.clone();
    let release_write_run = release_write.clone();
    *env.rig.runs.script.lock().unwrap() = Arc::new(move |run| {
        let write_started = write_started_run.clone();
        let release_write = release_write_run.clone();
        let ws_a = ws_a.clone();
        let ws_text = ws_text.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.review.start(&ws_text);
            let _ = run.review.ready().await;

            let guard = run.signal.track_tool_call("call-write-a", "write");
            let review_api = run.review.api();
            let thread = run.thread.as_str().to_owned();
            tokio::spawn(async move {
                let _guard = guard;
                write_started.notify_one();
                release_write.notified().await;
                let before = std::fs::read(&ws_a).ok().map_or(ReviewContent::Absent, ReviewContent::bytes);
                std::fs::write(&ws_a, "v3-late\n").unwrap();
                review_api
                    .record_tool_changes_with_modes(
                        &thread,
                        &ws_text,
                        vec![(
                            CallChange { path: plain_path(&ws_a), new_path: None, before, after: ReviewContent::bytes(b"v3-late\n".to_vec()) },
                            mixdog_core_api::turn_review::CallChangeModes { before_mode: Some(0o644), after_mode: Some(0o644), created_dirs: Vec::new() },
                        )],
                    )
                    .await;
            });

            run.cancel.cancelled().await;
            RunOutcome::Interrupted
        })
    });

    handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-sub-3", "input": { "prompt": "t3-run", "options": { "clientSubmissionId": "sub-3" } } }),
            "op-sub-3",
        ))
        .await
        .expect("start turn 3");
    mixdog_rt::time::timeout(Duration::from_secs(5), write_started.notified()).await.expect("tool write started");

    let preview = env.preview(&handle, &sub2).await;
    let h_undo = handle.clone();
    let pos = preview.position.clone();
    let tok = preview.preview_token.clone();
    let undo_task = tokio::spawn(async move {
        h_undo
            .request(request(
                "thread/undo",
                json!({
                    "threadId": h_undo.id,
                    "position": pos,
                    "previewToken": tok,
                    "mode": UndoMode::ConversationAndFiles,
                    "opId": "op-wait-tool-write",
                }),
                "op-wait-tool-write",
            ))
            .await
    });

    // The turn itself clears to idle immediately on abort, yet undo MUST stay in `Stopping` and
    // MUST NOT start `prepare_undo_to_point` while the detached tool write is still open.
    wait_until(|| idle(&handle)).await;
    caught_up(&handle).await;
    let during = handle.cell.view.load_full().state.pending_undo.clone().expect("pending undo while tool write open");
    assert_eq!(during.phase, PendingUndoPhase::Stopping, "undo must stay in Stopping until the open tool write ends");
    assert_eq!(env.undo_ops_entries(), 0, "prepare must not start while the tool write is still open");
    assert!(!undo_task.is_finished(), "undo must still be waiting on the open tool write");

    // Once the held tool write lands and ends, prepare proceeds, reverts `a.txt` to `v1\n`, and
    // no late bytes overwrite the reverted file.
    release_write.notify_waiters();
    let Reply::Value(val) = mixdog_rt::time::timeout(Duration::from_secs(10), undo_task)
        .await
        .expect("undo completes once tool write ends")
        .expect("undo task joined")
        .expect("undo succeeds")
    else {
        panic!("thread/undo returns value");
    };
    let resp: ThreadUndoResponse = serde_json::from_value(val).expect("ThreadUndoResponse");
    assert_eq!(resp.outcome, UndoOutcome::Committed, "got {resp:?}");
    assert_eq!(resp.reverted_files, 1, "a.txt reverted: {resp:?}");
    assert_eq!(env.read_ws("a.txt").as_deref(), Some("v1\n"), "reverted bytes must not be overwritten by the stopped turn's tool write");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ordinary_stop_returns_at_once_when_tool_ignores_cancel() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;

    let write_started = Arc::new(tokio::sync::Notify::new());
    let release_write = Arc::new(tokio::sync::Notify::new());
    let tracker: Arc<Mutex<Option<mixdog_agent::cancel::InFlightTools>>> = Arc::new(Mutex::new(None));
    let write_started_run = write_started.clone();
    let release_write_run = release_write.clone();
    let tracker_run = tracker.clone();
    *env.rig.runs.script.lock().unwrap() = Arc::new(move |run| {
        let write_started = write_started_run.clone();
        let release_write = release_write_run.clone();
        let tracker = tracker_run.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            *tracker.lock().unwrap() = Some(run.signal.in_flight_tools().clone());
            let guard = run.signal.track_tool_call("call-stubborn", "write");
            tokio::spawn(async move {
                let _guard = guard;
                write_started.notify_one();
                release_write.notified().await;
            });
            run.cancel.cancelled().await;
            RunOutcome::Interrupted
        })
    });

    handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-stop-t1", "input": { "prompt": "work", "options": { "clientSubmissionId": "sub-stop-1" } } }),
            "op-stop-t1",
        ))
        .await
        .expect("start turn");
    mixdog_rt::time::timeout(Duration::from_secs(5), write_started.notified()).await.expect("tool started");

    // Ordinary user Stop returns at once and clears the session to idle even while the tool call
    // ignores cancellation and stays open.
    mixdog_rt::time::timeout(
        Duration::from_secs(5),
        handle.stop(mixdog_core_api::thread::Stop { turn: None, restore_prompt: None, submission_id: None, ctx: CallContext::internal("user-stop") }),
    )
    .await
    .expect("ordinary Stop must return at once")
    .expect("ordinary Stop succeeds");

    wait_until(|| idle(&handle)).await;
    let in_flight = tracker.lock().unwrap().clone().expect("tracker captured");
    assert!(!in_flight.is_empty(), "tool ignoring cancellation is still open after ordinary Stop returned");

    release_write.notify_waiters();
    mixdog_rt::time::timeout(Duration::from_secs(5), in_flight.settled()).await.expect("cleanup releases tool");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stuck_in_flight_tool_enters_needs_attention_and_can_be_abandoned() {
    let env = UndoTestEnv::new();
    let tokens = mixdog_rt::testing::tokens();
    let provenance = WorkProvenanceStore::in_memory();
    env.directory.set_provenance(provenance.clone());
    let clock = Arc::new(TestClock(AtomicI64::new(1_700_000_000_000)));
    let board = JobBoard::new(clock.clone(), Some(env.directory.clone()), None);
    let exec = ExecRuntime::new(ExecConfig {
        tasks: Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(NoopStrips), || 1_700_000_000_000)),
        lanes: IoLanes {
            interactive: tokens.interactive_io,
            durability: tokens.durability_io,
            maintenance: tokens.maintenance_io,
            spawn: tokens.spawn_io,
            pty: tokens.pty_io,
        },
        spill_dir: env._root.path().join("spill"),
        data_dir: Some(env._root.path().join("exec-data")),
        skill_launcher_dir: None,
        notifier: Some(env.directory.clone()),
        survivors: None,
        wake: WakeHub::new(),
        policy: Arc::new(mixdog_tools::policy::exec::NodeCommandPolicy),
        elevation: Arc::new(OsPromptElevation),
        oem: None,
        skill_runtime: None,
        shell: Arc::new(FixedShell("/bin/sh".into())),
        script_syntax: Arc::new(DummySyntax),
        windows: false,
        powershell: false,
        warm_standby: false,
        now_ms: Arc::new(|| 1_700_000_000_000),
    });
    let shells = Arc::new(ShellControl::new(exec, Arc::new(NoopProcesses)));
    let controller = Arc::new(UndoWorkController::new(provenance, env.directory.clone(), board, shells, clock).with_barrier_timeout(Duration::from_millis(80)));
    env.directory.set_undo_work(controller);

    let handle = env.start_thread().await;
    env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;
    env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    let write_started = Arc::new(tokio::sync::Notify::new());
    let release_write = Arc::new(tokio::sync::Notify::new());
    let ws_text = env.ws_text.clone();
    let write_started_run = write_started.clone();
    let release_write_run = release_write.clone();
    *env.rig.runs.script.lock().unwrap() = Arc::new(move |run| {
        let write_started = write_started_run.clone();
        let release_write = release_write_run.clone();
        let ws_text = ws_text.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.review.start(&ws_text);
            let _ = run.review.ready().await;
            let guard = run.signal.track_tool_call("call-never-ends", "edit");
            tokio::spawn(async move {
                let _guard = guard;
                write_started.notify_one();
                release_write.notified().await;
            });
            run.cancel.cancelled().await;
            RunOutcome::Interrupted
        })
    });

    handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-stuck-t3", "input": { "prompt": "t3-stuck", "options": { "clientSubmissionId": "sub-stuck-3" } } }),
            "op-stuck-t3",
        ))
        .await
        .expect("start stuck turn 3");
    mixdog_rt::time::timeout(Duration::from_secs(5), write_started.notified()).await.expect("stuck tool started");

    let preview = env.preview(&handle, &sub2).await;
    let resp = mixdog_rt::time::timeout(
        Duration::from_secs(5),
        env.execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-stuck-undo"),
    )
    .await
    .expect("undo surfaces NeedsAttention instead of hanging")
    .expect("NeedsAttention response");

    match &resp.outcome {
        UndoOutcome::NeedsAttention { reason, jobs, .. } => {
            assert_eq!(*reason, UndoAttentionReason::BackgroundWorkNotStopped);
            assert!(jobs.iter().any(|j| j.id == "call-never-ends" && j.label == "edit"), "stuck tool call must be listed in NeedsAttention jobs: {jobs:?}");
        }
        other => panic!("expected NeedsAttention(BackgroundWorkNotStopped), got {other:?}"),
    }
    assert_eq!(env.undo_ops_entries(), 0, "prepare must never start when a tool call has not ended");
    assert_eq!(env.read_ws("a.txt").as_deref(), Some("v2\n"), "files remain untouched");

    // Retrying while the detached tool call is still open stays in NeedsAttention and never starts prepare.
    let Reply::Value(retry_val) = mixdog_rt::time::timeout(
        Duration::from_secs(5),
        handle.request(request("thread/undo", json!({ "threadId": handle.id, "opId": "op-stuck-undo" }), "op-stuck-undo")),
    )
    .await
    .expect("retry surfaces NeedsAttention instead of hanging")
    .expect("retry returns value") else {
        panic!("thread/undo retry returns value");
    };
    let retry_resp: ThreadUndoResponse = serde_json::from_value(retry_val).expect("ThreadUndoResponse");
    match &retry_resp.outcome {
        UndoOutcome::NeedsAttention { reason, jobs, .. } => {
            assert_eq!(*reason, UndoAttentionReason::BackgroundWorkNotStopped);
            assert!(jobs.iter().any(|j| j.id == "call-never-ends" && j.label == "edit"), "stuck tool call must still be listed on retry: {jobs:?}");
        }
        other => panic!("expected retry NeedsAttention(BackgroundWorkNotStopped), got {other:?}"),
    }
    assert_eq!(env.undo_ops_entries(), 0, "prepare must still not start on retry while the tool call is open");

    // User can cleanly abandon from NeedsAttention.
    let abandoned = env.abandon(&handle, "op-stuck-undo").await.expect("abandon succeeds");
    assert!(matches!(abandoned.outcome, UndoOutcome::Abandoned { reason: UndoAbandonReason::UserAbandoned, .. }));
    assert_eq!(env.undo_ops_entries(), 0, "prepare must remain unstarted after abandon");
    assert_eq!(env.read_ws("a.txt").as_deref(), Some("v2\n"), "files remain untouched after abandon");
    release_write.notify_waiters();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_waits_for_worker_turn_detached_tool_write_before_prepare() {
    let env = UndoTestEnv::new();
    let tokens = mixdog_rt::testing::tokens();
    let provenance = WorkProvenanceStore::in_memory();
    env.directory.set_provenance(provenance.clone());
    let clock = Arc::new(TestClock(AtomicI64::new(1_700_000_000_000)));
    let board = JobBoard::new(clock.clone(), Some(env.directory.clone()), None);
    let exec = ExecRuntime::new(ExecConfig {
        tasks: Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(NoopStrips), || 1_700_000_000_000)),
        lanes: IoLanes {
            interactive: tokens.interactive_io,
            durability: tokens.durability_io,
            maintenance: tokens.maintenance_io,
            spawn: tokens.spawn_io,
            pty: tokens.pty_io,
        },
        spill_dir: env._root.path().join("spill-worker"),
        data_dir: Some(env._root.path().join("exec-data-worker")),
        skill_launcher_dir: None,
        notifier: Some(env.directory.clone()),
        survivors: None,
        wake: WakeHub::new(),
        policy: Arc::new(mixdog_tools::policy::exec::NodeCommandPolicy),
        elevation: Arc::new(OsPromptElevation),
        oem: None,
        skill_runtime: None,
        shell: Arc::new(FixedShell("/bin/sh".into())),
        script_syntax: Arc::new(DummySyntax),
        windows: false,
        powershell: false,
        warm_standby: false,
        now_ms: Arc::new(|| 1_700_000_000_000),
    });
    let shells = Arc::new(ShellControl::new(exec, Arc::new(NoopProcesses)));
    let controller = Arc::new(UndoWorkController::new(provenance.clone(), env.directory.clone(), board, shells, clock));
    env.directory.set_undo_work(controller);

    let handle = env.start_thread().await;
    env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;
    env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    // Launch a worker session whose turn spawns a detached tool write, then aborts so `worker.cell.run`
    // clears and its provenance record is already terminal before undo runs.
    let worker = env.start_thread().await;
    let worker_started = Arc::new(tokio::sync::Notify::new());
    let release_worker_write = Arc::new(tokio::sync::Notify::new());
    let worker_turn_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let worker_started_run = worker_started.clone();
    let release_worker_run = release_worker_write.clone();
    let worker_turn_run = worker_turn_slot.clone();
    *env.rig.runs.script.lock().unwrap() = Arc::new(move |run| {
        let worker_started = worker_started_run.clone();
        let release_worker = release_worker_run.clone();
        let worker_turn = worker_turn_run.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            *worker_turn.lock().unwrap() = Some(run.turn.as_str().to_owned());
            let guard = run.signal.track_tool_call("call-worker-write", "write");
            tokio::spawn(async move {
                let _guard = guard;
                worker_started.notify_one();
                release_worker.notified().await;
            });
            run.cancel.cancelled().await;
            RunOutcome::Interrupted
        })
    });

    worker
        .request(request("turn/start", json!({ "threadId": worker.id, "opId": "op-worker-t1", "input": { "prompt": "worker-write" } }), "op-worker-t1"))
        .await
        .expect("start worker turn");
    mixdog_rt::time::timeout(Duration::from_secs(5), worker_started.notified()).await.expect("worker write started");
    worker
        .stop(mixdog_core_api::thread::Stop { turn: None, restore_prompt: None, submission_id: None, ctx: CallContext::internal("worker-stop") })
        .await
        .expect("stop worker turn");
    wait_until(|| idle(&worker) && worker.cell.run.load().is_none()).await;

    let preview = env.preview(&handle, &sub2).await;
    let lead_cut_turn = preview.turns[0].turn_id.as_str().to_owned();
    let worker_turn_id = worker_turn_slot.lock().unwrap().clone().expect("worker turn id");
    provenance
        .admit(mixdog_core_api::work_provenance::LaunchProvenance {
            task_id: "ag-worker-open-write".to_owned(),
            kind: mixdog_core_api::work_provenance::WorkKind::AgentTask,
            origin_thread: handle.id.as_str().to_owned(),
            turn_id: Some(lead_cut_turn),
            tool_call_id: None,
            parent_task_id: None,
            operation: Some("spawn".to_owned()),
            label: Some("worker-writer".to_owned()),
            worker_session_id: Some(worker.id.as_str().to_owned()),
            worker_turn_id: Some(worker_turn_id),
            queued_id: None,
            owns_worker_session: true,
            promoted: false,
            has_survivors: false,
            host_pid: 0,
            runtime_id: provenance.runtime_id().to_owned(),
            state: mixdog_core_api::work_provenance::WorkState::Cancelled,
            admitted_at_ms: 1,
            settled_at_ms: Some(2),
            completion_qid: None,
        })
        .await
        .expect("admit settled worker provenance");

    let preview = env.preview(&handle, &sub2).await;
    let h_undo = handle.clone();
    let pos = preview.position.clone();
    let tok = preview.preview_token.clone();
    let undo_task = tokio::spawn(async move {
        h_undo
            .request(request(
                "thread/undo",
                json!({
                    "threadId": h_undo.id,
                    "position": pos,
                    "previewToken": tok,
                    "mode": UndoMode::ConversationAndFiles,
                    "opId": "op-wait-worker-write",
                }),
                "op-wait-worker-write",
            ))
            .await
    });

    wait_until(|| handle.cell.view.load_full().state.pending_undo.as_ref().is_some_and(|p| p.phase == PendingUndoPhase::Stopping)).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(env.undo_ops_entries(), 0, "prepare must not start while the worker's detached tool write is open");
    assert!(!undo_task.is_finished(), "undo must wait for the worker's detached tool write");

    release_worker_write.notify_waiters();
    let Reply::Value(val) = mixdog_rt::time::timeout(Duration::from_secs(10), undo_task)
        .await
        .expect("undo completes once worker tool write ends")
        .expect("undo task joined")
        .expect("undo succeeds")
    else {
        panic!("thread/undo returns value");
    };
    let resp: ThreadUndoResponse = serde_json::from_value(val).expect("ThreadUndoResponse");
    assert_eq!(resp.outcome, UndoOutcome::Committed, "got {resp:?}");
    assert_eq!(env.read_ws("a.txt").as_deref(), Some("v1\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_waits_for_hidden_role_child_tool_write_across_linked_cancel_and_close() {
    struct NoRelease;
    impl super::agent_registry::RuntimeRelease for NoRelease {
        fn release(&self, _: &ThreadId, _: &str) {}
    }
    struct NoopYielder;
    #[async_trait::async_trait]
    impl mixdog_agent::env::Yielder for NoopYielder {
        async fn run_yielded(&self, task: futures::future::BoxFuture<'_, bool>, _cancel: Option<&mixdog_agent::cancel::Cancel>) -> Result<(), String> {
            let _ = task.await;
            Ok(())
        }
    }

    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;

    env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;
    env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    let providers = Arc::new(mixdog_ai::registry::providers::ProviderRegistry::new(Arc::new(super::testing::NoProviders)));
    let close = Arc::new(super::close::SessionClose::new(
        env.directory.clone(),
        providers,
        Arc::new(super::testing::NoShells),
        Arc::new(mixdog_tools::fs::ReadState::new(None)),
    ));
    let turns = Arc::new(super::agent_registry::SessionTurns::new(env.directory.clone(), Arc::new(NoRelease)));
    let dispatch = Arc::new(super::dispatch_sessions::DispatchThreads::new(env.directory.clone(), turns, close, None));

    // Parent turn 3 dispatches an ephemeral hidden-role child via `Cancel::linked` + `DispatchThreads::ask`
    // + `DispatchThreads::close` (mirroring `HiddenRoleRunner::admitted`). The child spawns a detached
    // tool write that stays open after `ask` returns and the child session closes.
    let child_write_started = Arc::new(tokio::sync::Notify::new());
    let release_child_write = Arc::new(tokio::sync::Notify::new());
    let lead_id = handle.id.clone();
    let ws_a = env.ws.join("a.txt");
    let ws_text = env.ws_text.clone();
    let dispatch_run = dispatch.clone();
    let child_started_run = child_write_started.clone();
    let release_child_run = release_child_write.clone();
    *env.rig.runs.script.lock().unwrap() = Arc::new(move |run| {
        let lead_id = lead_id.clone();
        let ws_a = ws_a.clone();
        let ws_text = ws_text.clone();
        let dispatch = dispatch_run.clone();
        let child_started = child_started_run.clone();
        let release_child = release_child_run.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            if run.thread == lead_id {
                run.review.start(&ws_text);
                let _ = run.review.ready().await;

                // Mirror `batch.rs` holding a guard for the parent's tool call while `admitted()` runs.
                let parent_call_guard = run.signal.track_tool_call("call-dispatch-child", "explore");
                let child_id = dispatch.create(serde_json::Map::new()).await.expect("create hidden child");
                let link = mixdog_agent::cancel::Cancel::linked(&[run.signal.clone(), mixdog_agent::cancel::Cancel::new()]);
                let _ = dispatch.ask(&child_id, "child-work", Some(ws_text.clone()), Arc::new(NoopYielder), &link).await;
                dispatch.close(&child_id, "ephemeral-error").await;
                drop(parent_call_guard);
                return RunOutcome::Interrupted;
            }

            // Ephemeral hidden-role child session: spawn a detached write tracked on the child's signal.
            let child_guard = run.signal.track_tool_call("call-child-write", "write");
            let review_api = run.review.api();
            let lead_thread = lead_id.as_str().to_owned();
            tokio::spawn(async move {
                let _child_guard = child_guard;
                child_started.notify_one();
                release_child.notified().await;
                let before = std::fs::read(&ws_a).ok().map_or(ReviewContent::Absent, ReviewContent::bytes);
                std::fs::write(&ws_a, "v3-child-late\n").unwrap();
                review_api
                    .record_tool_changes_with_modes(
                        &lead_thread,
                        &ws_text,
                        vec![(
                            CallChange { path: plain_path(&ws_a), new_path: None, before, after: ReviewContent::bytes(b"v3-child-late\n".to_vec()) },
                            mixdog_core_api::turn_review::CallChangeModes { before_mode: Some(0o644), after_mode: Some(0o644), created_dirs: Vec::new() },
                        )],
                    )
                    .await;
            });
            run.cancel.cancelled().await;
            RunOutcome::Interrupted
        })
    });

    handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-child-t3", "input": { "prompt": "t3-hidden-child", "options": { "clientSubmissionId": "sub-child-3" } } }),
            "op-child-t3",
        ))
        .await
        .expect("start turn 3");
    mixdog_rt::time::timeout(Duration::from_secs(5), child_write_started.notified()).await.expect("hidden-role child write started");

    let preview = env.preview(&handle, &sub2).await;
    let h_undo = handle.clone();
    let pos = preview.position.clone();
    let tok = preview.preview_token.clone();
    let undo_task = tokio::spawn(async move {
        h_undo
            .request(request(
                "thread/undo",
                json!({
                    "threadId": h_undo.id,
                    "position": pos,
                    "previewToken": tok,
                    "mode": UndoMode::ConversationAndFiles,
                    "opId": "op-wait-child-write",
                }),
                "op-wait-child-write",
            ))
            .await
    });

    // Parent turn exits immediately after `ask` + `close` and drops its own tool guard, yet undo must
    // stay in `Stopping` and must not start prepare while the hidden-role child's write is open.
    wait_until(|| idle(&handle)).await;
    caught_up(&handle).await;
    let during = handle.cell.view.load_full().state.pending_undo.clone().expect("pending undo while child write open");
    assert_eq!(during.phase, PendingUndoPhase::Stopping, "undo must stay in Stopping until the child write ends");
    assert_eq!(env.undo_ops_entries(), 0, "prepare must not start while hidden-role child write is open");
    assert!(!undo_task.is_finished(), "undo must still wait for hidden-role child write");

    release_child_write.notify_waiters();
    let Reply::Value(val) = mixdog_rt::time::timeout(Duration::from_secs(10), undo_task)
        .await
        .expect("undo completes once child write ends")
        .expect("undo task joined")
        .expect("undo succeeds")
    else {
        panic!("thread/undo returns value");
    };
    let resp: ThreadUndoResponse = serde_json::from_value(val).expect("ThreadUndoResponse");
    assert_eq!(resp.outcome, UndoOutcome::Committed, "got {resp:?}");
    assert_eq!(env.read_ws("a.txt").as_deref(), Some("v1\n"), "reverted file must not be overwritten by hidden-role child");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ordinary_stop_with_queued_prompt_keeps_stopped_turns_changes_card() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;

    let turn_a_ready = Arc::new(tokio::sync::Notify::new());
    let release_stubborn = Arc::new(tokio::sync::Notify::new());
    let turn_b_done = Arc::new(tokio::sync::Notify::new());
    let ws = env.ws.clone();
    let ws_text = env.ws_text.clone();
    let turn_a_ready_run = turn_a_ready.clone();
    let release_stubborn_run = release_stubborn.clone();
    let turn_b_done_run = turn_b_done.clone();
    *env.rig.runs.script.lock().unwrap() = Arc::new(move |run| {
        let ws = ws.clone();
        let ws_text = ws_text.clone();
        let turn_a_ready = turn_a_ready_run.clone();
        let release_stubborn = release_stubborn_run.clone();
        let turn_b_done = turn_b_done_run.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.review.start(&ws_text);
            let _ = run.review.ready().await;

            let prompt_text = match &run.input.prompt {
                mixdog_protocol::PromptContent::Text(t) => t.as_str(),
                mixdog_protocol::PromptContent::Parts(_) => "",
            };
            if prompt_text == "turn-a" {
                // Turn A writes `a.txt` and ALSO has an open tool call that ignores cancellation.
                let path = ws.join("a.txt");
                std::fs::write(&path, "from-turn-a\n").unwrap();
                run.review
                    .api()
                    .record_tool_changes_with_modes(
                        run.thread.as_str(),
                        &ws_text,
                        vec![(
                            CallChange {
                                path: plain_path(&path),
                                new_path: None,
                                before: ReviewContent::Absent,
                                after: ReviewContent::bytes(b"from-turn-a\n".to_vec()),
                            },
                            mixdog_core_api::turn_review::CallChangeModes { before_mode: None, after_mode: Some(0o644), created_dirs: Vec::new() },
                        )],
                    )
                    .await;
                let guard = run.signal.track_tool_call("call-ignores-cancel", "write");
                tokio::spawn(async move {
                    let _guard = guard;
                    release_stubborn.notified().await;
                });
                turn_a_ready.notify_one();
                run.cancel.cancelled().await;
                return RunOutcome::Interrupted;
            }

            // Queued Turn B starts immediately after ordinary Stop and edits `b.txt`.
            let path = ws.join("b.txt");
            std::fs::write(&path, "from-turn-b\n").unwrap();
            run.review
                .api()
                .record_tool_changes_with_modes(
                    run.thread.as_str(),
                    &ws_text,
                    vec![(
                        CallChange {
                            path: plain_path(&path),
                            new_path: None,
                            before: ReviewContent::Absent,
                            after: ReviewContent::bytes(b"from-turn-b\n".to_vec()),
                        },
                        mixdog_core_api::turn_review::CallChangeModes { before_mode: None, after_mode: Some(0o644), created_dirs: Vec::new() },
                    )],
                )
                .await;
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from(format!("a-{}", run.turn)),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({ "text": "done-b" }),
                    prompt: None,
                })
                .await
                .expect("commit");
            turn_b_done.notify_one();
            // A reply with text: a turn that finishes with nothing to say stores no end.
            RunOutcome::Completed(Box::new(mixdog_agent::agent_tool::flow::seams::TurnResult { content: "done-b".into(), ..Default::default() }))
        })
    });

    handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-a", "input": { "prompt": "turn-a", "options": { "clientSubmissionId": "sub-a" } } }),
            "op-a",
        ))
        .await
        .expect("start turn A");
    mixdog_rt::time::timeout(Duration::from_secs(5), turn_a_ready.notified()).await.expect("turn A ready");

    // Queue follow-up prompt Turn B while Turn A is still running.
    handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-b", "input": { "prompt": "turn-b", "options": { "clientSubmissionId": "sub-b" } } }),
            "op-b",
        ))
        .await
        .expect("queue turn B");
    wait_until(|| !handle.cell.queue.load().is_empty()).await;

    // Ordinary Stop interrupts Turn A immediately and drains queued Turn B while Turn A's stubborn tool stays open.
    mixdog_rt::time::timeout(
        Duration::from_secs(5),
        handle.stop(mixdog_core_api::thread::Stop {
            turn: None,
            restore_prompt: None,
            submission_id: None,
            ctx: CallContext::internal("user-stop-with-queue"),
        }),
    )
    .await
    .expect("ordinary Stop returns at once")
    .expect("ordinary Stop succeeds");

    mixdog_rt::time::timeout(Duration::from_secs(5), turn_b_done.notified()).await.expect("queued turn B ran");
    wait_until(|| idle(&handle)).await;

    // Wait for Turn A's late seal amendment to land even though Turn A's stubborn tool call is STILL open.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let has_turn_a_card = handle.cell.view.load_full().items.iter().any(|item| {
            matches!(
                item.as_ref(),
                ThreadItem::TurnEnd { checkpoint_id: Some(cp), changes: Some(changes), .. }
                    if cp == "sub-a" && changes.files.iter().any(|f| f.path.ends_with("a.txt"))
            )
        });
        if has_turn_a_card {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "ordinarily stopped turn A lost its changes card when queued turn B started while a tool ignored cancel"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Turn B also keeps its own changes card.
    wait_until(|| {
        handle.cell.view.load_full().items.iter().any(|item| {
            matches!(
                item.as_ref(),
                ThreadItem::TurnEnd { checkpoint_id: Some(cp), changes: Some(changes), .. }
                    if cp == "sub-b" && changes.files.iter().any(|f| f.path.ends_with("b.txt"))
            )
        })
    })
    .await;

    release_stubborn.notify_waiters();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_to_point_session_excludes_hand_edited_path_while_restoring_others() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;

    env.plan_edits("t1", vec![("clean.txt", Some("c1\n")), ("hand.txt", Some("h1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;

    env.plan_edits("t2", vec![("clean.txt", Some("c2\n")), ("hand.txt", Some("h2\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    // User hand-edits `hand.txt` after turn 2 while `clean.txt` stays clean.
    env.write_ws("hand.txt", "h2-user-edit\n");

    let preview = env.preview(&handle, &sub2).await;
    let files_choice = preview.choices.iter().find(|c| c.mode == UndoMode::ConversationAndFiles).expect("files choice");
    assert!(files_choice.available, "one excluded path must not disable ConversationAndFiles: {files_choice:?}");
    let clean_f = preview.files.iter().find(|f| f.path == "clean.txt").expect("clean.txt");
    assert_eq!(clean_f.state, UndoFileState::Revertable);
    let hand_f = preview.files.iter().find(|f| f.path == "hand.txt").expect("hand.txt");
    assert_eq!(hand_f.state, UndoFileState::NotRevertable);
    assert_eq!(hand_f.reason, Some(UndoFileReason::ChangedByUser));

    let resp = env
        .execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-session-partial-1")
        .await
        .expect("undo commits with partial exclusion");
    assert_eq!(resp.outcome, UndoOutcome::Committed, "{resp:?}");
    assert_eq!(resp.reverted_files, 1);
    assert_eq!(resp.unreverted_paths, vec!["hand.txt".to_owned()]);
    assert!(
        resp.unreverted_refusals.iter().any(|r| r.reason == UndoFileReason::ChangedByUser && r.paths.iter().any(|p| p == "hand.txt")),
        "receipt must carry ChangedByUser for hand.txt, got {:?}",
        resp.unreverted_refusals
    );
    assert!(!resp.files_state_unknown);
    assert_eq!(env.read_ws("clean.txt").as_deref(), Some("c1\n"));
    assert_eq!(env.read_ws("hand.txt").as_deref(), Some("h2-user-edit\n"));
    assert_eq!(env.undo_ops_entries(), 0, "op dir must be reclaimed cleanly");

    // Late hand-edit between clean preview and execute still restores the other clean file and reports the edited one with its true reason.
    env.plan_edits("t3", vec![("a.txt", Some("a1\n")), ("b.txt", Some("b1\n"))]);
    let sub3 = env.run_turn(&handle, "t3", "sub-3").await;
    let clean_preview = env.preview(&handle, &sub3).await;
    assert!(clean_preview.choices.iter().any(|c| c.mode == UndoMode::ConversationAndFiles && c.available));

    env.write_ws("b.txt", "b1-user-late\n");
    let resp2 = env
        .execute(&handle, &clean_preview.position, &clean_preview.preview_token, UndoMode::ConversationAndFiles, "op-session-partial-2")
        .await
        .expect("undo commits with late hand-edit exclusion");
    assert_eq!(resp2.outcome, UndoOutcome::Committed, "{resp2:?}");
    assert_eq!(resp2.reverted_files, 1);
    assert_eq!(resp2.unreverted_paths, vec!["b.txt".to_owned()]);
    assert!(
        resp2.unreverted_refusals.iter().any(|r| r.reason == UndoFileReason::ChangedByUser && r.paths.iter().any(|p| p == "b.txt")),
        "receipt must carry ChangedByUser for late hand-edit b.txt, got {:?}",
        resp2.unreverted_refusals
    );
    assert_eq!(env.read_ws("a.txt"), None);
    assert_eq!(env.read_ws("b.txt").as_deref(), Some("b1-user-late\n"));
}

/// Regression (finding 4): confirming `ConversationAndFiles` while a turn is still running must
/// still refuse in Phase 2 when that turn stops without producing any revertable edits, never
/// cutting the conversation with nothing restored.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_to_point_refuses_when_running_turn_stops_without_edits() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;

    let started = Arc::new(tokio::sync::Notify::new());
    let started_run = started.clone();
    let ws_text = env.ws_text.clone();
    *env.rig.runs.script.lock().unwrap() = Arc::new(move |run| {
        let started = started_run.clone();
        let ws_text = ws_text.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.review.start(&ws_text);
            let _ = run.review.ready().await;
            started.notify_one();
            run.cancel.cancelled().await;
            RunOutcome::Interrupted
        })
    });

    handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-start-empty", "input": { "prompt": "empty-run", "options": { "clientSubmissionId": "sub-empty-run" } } }),
            "op-start-empty",
        ))
        .await
        .expect("start running turn");
    mixdog_rt::time::timeout(Duration::from_secs(5), started.notified()).await.expect("running turn started");

    let preview = env.preview(&handle, "sub-empty-run").await;
    assert!(
        preview.choices.iter().any(|c| c.mode == UndoMode::ConversationAndFiles && c.available),
        "ConversationAndFiles is offered while turn is running: {:?}",
        preview.choices
    );

    let resp = env
        .execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-empty-stop")
        .await
        .expect("execute returns Abandoned");
    assert!(
        matches!(resp.outcome, UndoOutcome::Abandoned { reason: UndoAbandonReason::NoFileChanges, .. }),
        "expected Abandoned(NoFileChanges) when running turn stops with no edits, got {resp:?}"
    );
    assert!(!rows(&handle).is_empty(), "conversation must not be cut when nothing is restorable");
}

/// Regression (finding 5): the committed receipt is built directly from what prepare excluded,
/// reporting each path with its true reason (`ChangedByUser` for a late hand-edit,
/// `ReviewStateUnknown` — never `BinaryOrOversized` — for a failed per-path scan, and
/// `BinaryOrOversized` for an over-limit file).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_to_point_receipt_reports_prepared_exclusions_with_true_reasons() {
    let mut env = UndoTestEnv::new();
    let handle = env.start_thread().await;

    env.plan_edits("t1", vec![("clean.txt", Some("c1\n")), ("late.txt", Some("l1\n"))]);
    let sub1 = env.run_turn(&handle, "t1", "sub-1").await;

    // Attach two per-path recovery exclusions onto sub-1's stored record: a failed scan and an over-limit file.
    let changes_dir = env.review_dir.join("turn-snapshots").join("changes");
    let mut patched = false;
    for entry in std::fs::read_dir(&changes_dir).expect("changes dir").flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
            continue;
        }
        let raw = std::fs::read_to_string(&path).expect("read jsonl");
        let lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
        let Some(first_raw) = lines.first() else { continue };
        let Ok(mut base) = serde_json::from_str::<serde_json::Value>(first_raw) else { continue };
        if base.get("sessionId").and_then(|v| v.as_str()) != Some(handle.id.as_str()) {
            continue;
        }
        let recovery_val = json!({
            "root": env.ws_text,
            "kind": "non_git",
            "paths": [
                {
                    "relPath": "scan_fail.txt",
                    "start": { "kind": "absent" },
                    "end": { "kind": "excluded", "reason": "scan_failed", "detail": "snapshot scan failed" },
                    "state": "applied",
                    "status": "X"
                },
                {
                    "relPath": "oversized.bin",
                    "start": { "kind": "absent" },
                    "end": { "kind": "excluded", "reason": "over_size_limit", "detail": "exceeded 2 MiB raw file limit" },
                    "state": "applied",
                    "status": "X"
                }
            ]
        });
        if let Some(records) = base.get_mut("records").and_then(|v| v.as_array_mut()) {
            for r in records {
                if r.get("checkpointId").and_then(|v| v.as_str()) == Some(sub1.as_str())
                    && let Some(obj) = r.as_object_mut()
                {
                    obj.insert("recovery".into(), recovery_val.clone());
                    patched = true;
                }
            }
        }
        let mut out_lines = vec![serde_json::to_string(&base).unwrap()];
        for l in lines.iter().skip(1) {
            if let Ok(mut delta) = serde_json::from_str::<serde_json::Value>(l) {
                if let Some(r) = delta.get_mut("record")
                    && r.get("checkpointId").and_then(|v| v.as_str()) == Some(sub1.as_str())
                    && let Some(obj) = r.as_object_mut()
                {
                    obj.insert("recovery".into(), recovery_val.clone());
                    patched = true;
                }
                out_lines.push(serde_json::to_string(&delta).unwrap());
            }
        }
        std::fs::write(&path, format!("{}\n", out_lines.join("\n"))).expect("write patched jsonl");
    }
    assert!(patched, "must patch sub-1 record with recovery exclusions");

    // Restart session directory so TurnReview reloads the updated record from disk.
    let thread_id = handle.id.clone();
    drop(handle);
    let handle = env.restart_and_reopen(&thread_id).await;

    let preview = env.preview(&handle, &sub1).await;
    assert!(preview.choices.iter().any(|c| c.mode == UndoMode::ConversationAndFiles && c.available));

    // Late hand-edit after preview, before execute.
    env.write_ws("late.txt", "l1-user-late\n");

    let resp = env
        .execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-receipt-reasons")
        .await
        .expect("undo commits with prepared exclusions");
    assert_eq!(resp.outcome, UndoOutcome::Committed, "{resp:?}");
    assert_eq!(resp.reverted_files, 1);
    assert_eq!(env.read_ws("clean.txt"), None);
    assert_eq!(env.read_ws("late.txt").as_deref(), Some("l1-user-late\n"));

    for expected_path in ["late.txt", "scan_fail.txt", "oversized.bin"] {
        assert!(resp.unreverted_paths.iter().any(|p| p == expected_path), "missing {expected_path} in {:?}", resp.unreverted_paths);
    }
    assert!(
        resp.unreverted_refusals.iter().any(|r| r.reason == UndoFileReason::ChangedByUser && r.paths.iter().any(|p| p == "late.txt")),
        "late.txt must have ChangedByUser, got {:?}",
        resp.unreverted_refusals
    );
    assert!(
        resp.unreverted_refusals.iter().any(|r| r.reason == UndoFileReason::ReviewStateUnknown && r.paths.iter().any(|p| p == "scan_fail.txt")),
        "scan_fail.txt must have ReviewStateUnknown (not BinaryOrOversized), got {:?}",
        resp.unreverted_refusals
    );
    assert!(
        !resp.unreverted_refusals.iter().any(|r| r.reason == UndoFileReason::BinaryOrOversized && r.paths.iter().any(|p| p == "scan_fail.txt")),
        "scan_fail.txt must NEVER be classified as BinaryOrOversized, got {:?}",
        resp.unreverted_refusals
    );
    assert!(
        resp.unreverted_refusals.iter().any(|r| r.reason == UndoFileReason::BinaryOrOversized && r.paths.iter().any(|p| p == "oversized.bin")),
        "oversized.bin must have BinaryOrOversized, got {:?}",
        resp.unreverted_refusals
    );
}

/// Regression (finding 7): crashing at `AfterCutBeforeReclaim` on an ordinary commit that had an
/// excluded path (`unreverted_paths` non-empty, `preserve_op_dir == false`) MUST still run settled
/// reclaim on restart and remove `<store>/undo-ops/<op_hash>`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_to_point_after_cut_before_reclaim_reclaims_op_dir_with_excluded_path() {
    let mut env = UndoTestEnv::new();
    let handle = env.start_thread().await;
    let thread_id = handle.id.clone();

    env.plan_edits("t1", vec![("clean.txt", Some("c1\n")), ("hand.txt", Some("h1\n"))]);
    let sub1 = env.run_turn(&handle, "t1", "sub-1").await;

    env.write_ws("hand.txt", "h1-user-edit\n");
    let preview = env.preview(&handle, &sub1).await;
    assert!(preview.choices.iter().any(|c| c.mode == UndoMode::ConversationAndFiles && c.available));

    arm_undo_crash(thread_id.as_str(), "op-reclaim-excl", UndoCrashPoint::AfterCutBeforeReclaim);
    let _ = env.execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-reclaim-excl").await;
    clear_undo_crash(thread_id.as_str(), "op-reclaim-excl");

    // Op dir is still on disk immediately after crashing before reclaim.
    assert_eq!(env.undo_ops_entries(), 1, "op dir must still exist right after AfterCutBeforeReclaim crash");
    assert_eq!(env.read_ws("clean.txt"), None);
    assert_eq!(env.read_ws("hand.txt").as_deref(), Some("h1-user-edit\n"));

    // Restart and reopen thread: recover_pending_undo must reclaim the op dir despite non-empty `unreverted_paths`.
    drop(handle);
    let reopened = env.restart_and_reopen(&thread_id).await;
    wait_until(|| env.undo_ops_entries() == 0).await;

    let pending = reopened.cell.view.load_full().state.pending_undo.clone().expect("settled receipt retained");
    let receipt = pending.receipt.expect("committed receipt");
    assert_eq!(receipt.outcome, UndoOutcome::Committed);
    assert_eq!(receipt.unreverted_paths, vec!["hand.txt".to_owned()]);
    assert!(
        receipt.unreverted_refusals.iter().any(|r| r.reason == UndoFileReason::ChangedByUser && r.paths.iter().any(|p| p == "hand.txt")),
        "settled receipt must retain ChangedByUser for hand.txt, got {:?}",
        receipt.unreverted_refusals
    );
}

/// Regression: in a real Git workspace with three turns where the agent creates `hand_edited.txt`
/// (later edited outside the app) and a 2.6 MiB `oversized.txt`, preview and the committed
/// receipt must report the exact same reason (`ChangedByUser` for `hand_edited.txt`,
/// `BinaryOrOversized` for `oversized.txt`) — never `ReviewStateUnknown` from re-sealing the
/// latest turn during execute's stopping phase.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_to_point_git_created_file_hand_edited_matches_preview_and_receipt_reason() {
    let env = UndoTestEnv::new();
    let git = |args: &[&str]| {
        let out = mixdog_scm::git_launch::std_command()
            .args(["-c", "user.name=test", "-c", "user.email=test@example.com", "-c", "maintenance.auto=false"])
            .args(args)
            .current_dir(&env.ws)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    };
    git(&["init", "-b", "main"]);
    env.write_ws("base.txt", "base\n");
    git(&["add", "base.txt"]);
    git(&["commit", "-m", "init"]);

    let handle = env.start_thread().await;

    // Turn 1: create `hand_edited.txt` and `clean.txt`.
    env.plan_edits("t1", vec![("hand_edited.txt", Some("agent v1\n")), ("clean.txt", Some("clean v1\n"))]);
    let sub1 = env.run_turn(&handle, "t1", "sub-1").await;

    // Turn 2: create `mid.txt`.
    env.plan_edits("t2", vec![("mid.txt", Some("mid v1\n"))]);
    let _sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    // Turn 3: write an oversized `oversized.txt` outside the edit tool (exceeds 10 MiB recovery limit)
    // while `hand_edited.txt` exists untracked at Turn 3 start.
    const OVERSIZED_BYTES: usize = 10 * 1024 * 1024 + 1024;
    let ws_for_t3 = env.ws.clone();
    let ws_text_t3 = env.ws_text.clone();
    *env.rig.runs.script.lock().unwrap() = Arc::new(move |run| {
        let ws = ws_for_t3.clone();
        let ws_text = ws_text_t3.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.review.start(&ws_text);
            let _ = run.review.ready().await;
            std::fs::write(ws.join("oversized.txt"), vec![b'x'; OVERSIZED_BYTES]).expect("write oversized");
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from(format!("a-{}", run.turn)),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({ "text": "created oversized" }),
                    prompt: None,
                })
                .await
                .expect("commit");
            RunOutcome::Completed(Default::default())
        })
    });
    let _sub3 = env.run_turn(&handle, "t3", "sub-3").await;

    // Edit `hand_edited.txt` outside the app after all three turns sealed.
    env.write_ws("hand_edited.txt", "edited outside app\n");

    let preview = env.preview(&handle, &sub1).await;
    assert!(preview.choices.iter().any(|c| c.mode == UndoMode::ConversationAndFiles && c.available), "{:?}", preview.choices);
    let preview_hand = preview.files.iter().find(|f| f.path == "hand_edited.txt").expect("hand_edited.txt in preview");
    assert_eq!(preview_hand.state, UndoFileState::NotRevertable);
    assert_eq!(preview_hand.reason, Some(UndoFileReason::ChangedByUser), "preview reason for hand_edited.txt: {preview_hand:?}");
    let preview_over = preview.files.iter().find(|f| f.path == "oversized.txt").expect("oversized.txt in preview");
    assert_eq!(preview_over.state, UndoFileState::NotRevertable);
    assert_eq!(preview_over.reason, Some(UndoFileReason::BinaryOrOversized), "preview reason for oversized.txt: {preview_over:?}");

    let resp =
        env.execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-git-hand-edited").await.expect("undo commits");
    assert_eq!(resp.outcome, UndoOutcome::Committed, "{resp:?}");
    assert_eq!(env.read_ws("clean.txt"), None);
    assert_eq!(env.read_ws("mid.txt"), None);
    assert_eq!(env.read_ws("hand_edited.txt").as_deref(), Some("edited outside app\n"));
    assert_eq!(std::fs::metadata(env.ws.join("oversized.txt")).expect("oversized exists").len(), OVERSIZED_BYTES as u64);

    let receipt_hand_reason = resp.unreverted_refusals.iter().find(|r| r.paths.iter().any(|p| p == "hand_edited.txt")).map(|r| r.reason);
    assert_eq!(
        receipt_hand_reason, preview_hand.reason,
        "committed receipt reason for hand_edited.txt must equal preview reason (ChangedByUser, never ReviewStateUnknown): {:?}",
        resp.unreverted_refusals
    );
    let receipt_over_reason = resp.unreverted_refusals.iter().find(|r| r.paths.iter().any(|p| p == "oversized.txt")).map(|r| r.reason);
    assert_eq!(
        receipt_over_reason, preview_over.reason,
        "committed receipt reason for oversized.txt must equal preview reason: {:?}",
        resp.unreverted_refusals
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_to_point_session_force_restore_per_file_all_and_hard_refusal_blocking() {
    let env = UndoTestEnv::new();
    env.write_ws("hand1.txt", "h1-v0\n");
    env.write_ws("hand2.txt", "h2-v0\n");

    let handle = env.start_thread().await;

    // Turn 1: edits hand1.txt and hand2.txt.
    env.plan_edits("t1", vec![("hand1.txt", Some("h1-v1\n")), ("hand2.txt", Some("h2-v1\n"))]);
    let sub1 = env.run_turn(&handle, "t1", "sub-1").await;

    // User hand-edits both files after Turn 1 seals (all files in range are hand-edited).
    env.write_ws("hand1.txt", "h1-user\n");
    env.write_ws("hand2.txt", "h2-user\n");

    let preview = env.preview(&handle, &sub1).await;
    let files_choice = preview.choices.iter().find(|c| c.mode == UndoMode::ConversationAndFiles).expect("files choice");
    assert!(!files_choice.available, "default files choice stays unavailable when all files are hand-edited: {files_choice:?}");
    for path in ["hand1.txt", "hand2.txt"] {
        let f = preview.files.iter().find(|f| f.path == path).expect(path);
        assert_eq!(f.state, UndoFileState::NotRevertable);
        assert_eq!(f.reason, Some(UndoFileReason::ChangedByUser));
        assert!(f.force_restorable, "{path} must be force_restorable in preview.files: {f:?}");
        let tf = preview.turns.iter().flat_map(|t| t.files.iter()).find(|f| f.path == path).expect(path);
        assert!(tf.force_restorable, "{path} must be force_restorable in preview.turns: {tf:?}");
    }

    // Default execute (no force) refuses and leaves both files untouched.
    let refused = env
        .execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-default-refuse")
        .await
        .expect("default execute returns abandoned");
    assert!(
        matches!(refused.outcome, UndoOutcome::Abandoned { reason: UndoAbandonReason::FileChanged, .. }),
        "expected FileChanged abandon without force: {refused:?}"
    );
    assert_eq!(env.read_ws("hand1.txt").as_deref(), Some("h1-user\n"));
    assert_eq!(env.read_ws("hand2.txt").as_deref(), Some("h2-user\n"));

    // Per-file force (`hand1.txt` only): commits, restores hand1 to turn-start, leaves hand2 untouched with ChangedByUser refusal,
    // and keeps hand1's user bytes recoverable via Reapply.
    let resp_one = env
        .execute_with_force(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-force-one", false, &["hand1.txt"])
        .await
        .expect("per-file force execute");
    assert_eq!(resp_one.outcome, UndoOutcome::Committed, "{resp_one:?}");
    assert_eq!(resp_one.reverted_files, 1);
    assert_eq!(env.read_ws("hand1.txt").as_deref(), Some("h1-v0\n"));
    assert_eq!(env.read_ws("hand2.txt").as_deref(), Some("h2-user\n"));
    assert_eq!(resp_one.unreverted_paths, vec!["hand2.txt".to_owned()]);
    assert!(
        resp_one.unreverted_refusals.iter().any(|r| r.reason == UndoFileReason::ChangedByUser && r.paths.iter().any(|p| p == "hand2.txt")),
        "{:?}",
        resp_one.unreverted_refusals
    );

    // Reapply brings back hand1's user bytes.
    let listed = handle
        .deps
        .turn_review
        .turn_changes(handle.id.as_str(), mixdog_core_api::turn_review::ChangesRead { checkpoint_id: sub1.clone(), patch: false, file: None })
        .await
        .expect("turn_changes");
    let rev = listed.get("revision").and_then(serde_json::Value::as_f64).unwrap();
    handle.deps.turn_review.reapply_turn_changes(handle.id.as_str(), &sub1, None, rev).await.expect("reapply sub1");
    assert_eq!(env.read_ws("hand1.txt").as_deref(), Some("h1-user\n"));
    assert_eq!(env.read_ws("hand2.txt").as_deref(), Some("h2-user\n"));

    // Turn 2 + forceAllModified: restores all hand-edited files, and hard refusal (missing root) still blocks forceAllModified.
    env.write_ws("all1.txt", "a1-v0\n");
    env.write_ws("all2.txt", "a2-v0\n");
    env.plan_edits("t2", vec![("all1.txt", Some("a1-v1\n")), ("all2.txt", Some("a2-v1\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;
    env.write_ws("all1.txt", "a1-user\n");
    env.write_ws("all2.txt", "a2-user\n");

    let preview2 = env.preview(&handle, &sub2).await;
    let resp_all = env
        .execute_with_force(&handle, &preview2.position, &preview2.preview_token, UndoMode::ConversationAndFiles, "op-force-all", true, &[])
        .await
        .expect("force all execute");
    assert_eq!(resp_all.outcome, UndoOutcome::Committed, "{resp_all:?}");
    assert_eq!(resp_all.reverted_files, 2);
    assert!(resp_all.unreverted_paths.is_empty(), "{:?}", resp_all.unreverted_paths);
    assert_eq!(env.read_ws("all1.txt").as_deref(), Some("a1-v0\n"));
    assert_eq!(env.read_ws("all2.txt").as_deref(), Some("a2-v0\n"));

    // Hard refusal (missing worktree root) must still refuse even with forceAllModified: true.
    env.write_ws("hard.txt", "hr-v0\n");
    env.plan_edits("t3", vec![("hard.txt", Some("hr-v1\n"))]);
    let sub3 = env.run_turn(&handle, "t3", "sub-3").await;
    std::fs::remove_dir_all(&env.ws).expect("remove workspace root");
    let preview3 = env.preview(&handle, &sub3).await;
    let resp_hard = env
        .execute_with_force(&handle, &preview3.position, &preview3.preview_token, UndoMode::ConversationAndFiles, "op-hard-refuse", true, &[])
        .await
        .expect("hard refusal execute");
    assert!(matches!(resp_hard.outcome, UndoOutcome::Abandoned { .. }), "hard refusal must stay blocking even with forceAllModified: {resp_hard:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_to_point_session_shared_folder_not_covered_scope_in_preview_and_receipt() {
    let env = UndoTestEnv::new();
    let git = |args: &[&str]| {
        let out = mixdog_scm::git_launch::std_command()
            .args(["-c", "user.name=test", "-c", "user.email=test@example.com", "-c", "maintenance.auto=false"])
            .args(args)
            .current_dir(&env.ws)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    };
    git(&["init", "-b", "main"]);
    env.write_ws("tool_edit.txt", "v0\n");
    env.write_ws("shared_cmd.txt", "cmd0\n");
    git(&["add", "."]);
    git(&["commit", "-m", "init"]);

    let handle = env.start_thread().await;

    // Hold a second session's turn open on the same git checkout so Turn 1 runs contended.
    let other_token = handle
        .deps
        .turn_review
        .begin_turn(&env.ws_text, "other-session", mixdog_core_api::turn_review::TurnOpen { checkpoint_id: "other-cp".into() })
        .await
        .expect("other session begin_turn");

    env.plan_edits("t1", vec![("tool_edit.txt", Some("v1\n"))]);
    let sub1 = env.run_turn(&handle, "t1", "sub-1").await;
    env.write_ws("shared_cmd.txt", "cmd-unrecorded\n");
    assert!(handle.deps.turn_review.complete_turn("other-session", Some(&other_token)).await);

    let expected_scope = UndoNotCoveredScope { scope: UndoNotCoveredScopeKind::CommandChanges, reason: UndoNotCoveredReason::SharedFolder };
    let preview = env.preview(&handle, &sub1).await;
    assert!(preview.not_covered_scopes.contains(&expected_scope), "preview must report shared-folder not_covered_scopes: {:?}", preview.not_covered_scopes);

    let resp = env
        .execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-shared-files")
        .await
        .expect("execute ConversationAndFiles");
    assert_eq!(resp.outcome, UndoOutcome::Committed, "{resp:?}");
    assert_eq!(resp.reverted_files, 1);
    assert_eq!(env.read_ws("tool_edit.txt").as_deref(), Some("v0\n"));
    assert_eq!(env.read_ws("shared_cmd.txt").as_deref(), Some("cmd-unrecorded\n"));
    assert!(
        resp.not_covered_scopes.contains(&expected_scope),
        "committed ConversationAndFiles receipt must carry shared-folder not_covered_scopes: {:?}",
        resp.not_covered_scopes
    );

    // ConversationOnly mode shows the scope in preview but omits it on the committed receipt since no files were reverted.
    let other_token_2 = handle
        .deps
        .turn_review
        .begin_turn(&env.ws_text, "other-session-2", mixdog_core_api::turn_review::TurnOpen { checkpoint_id: "other-cp-2".into() })
        .await
        .expect("other session 2 begin_turn");
    env.plan_edits("t2", vec![("tool_edit.txt", Some("v2\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;
    assert!(handle.deps.turn_review.complete_turn("other-session-2", Some(&other_token_2)).await);

    let preview2 = env.preview(&handle, &sub2).await;
    assert!(preview2.not_covered_scopes.contains(&expected_scope), "{:?}", preview2.not_covered_scopes);
    let resp_conv = env
        .execute(&handle, &preview2.position, &preview2.preview_token, UndoMode::ConversationOnly, "op-shared-conv-only")
        .await
        .expect("execute ConversationOnly");
    assert_eq!(resp_conv.outcome, UndoOutcome::Committed, "{resp_conv:?}");
    assert!(
        resp_conv.not_covered_scopes.is_empty(),
        "ConversationOnly receipt should not report file-undo not_covered_scopes: {:?}",
        resp_conv.not_covered_scopes
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn finding_b_session_force_restore_during_running_turn_stops_and_restores_sealed_hand_edited_file() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;

    env.write_ws("hand.txt", "h0\n");
    env.plan_edits("t1", vec![("hand.txt", Some("h1\n"))]);
    let sub1 = env.run_turn(&handle, "t1", "sub-1").await;

    // User hand-edits hand.txt after Turn 1 seals.
    env.write_ws("hand.txt", "h1-user\n");

    // Start Turn 2 and hold it running (unsealed).
    let started = Arc::new(tokio::sync::Notify::new());
    let started_run = started.clone();
    let ws_text = env.ws_text.clone();
    *env.rig.runs.script.lock().unwrap() = Arc::new(move |run| {
        let started = started_run.clone();
        let ws_text = ws_text.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.review.start(&ws_text);
            let _ = run.review.ready().await;
            started.notify_one();
            run.cancel.cancelled().await;
            RunOutcome::Interrupted
        })
    });

    handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-start-t2", "input": { "prompt": "t2-running", "options": { "clientSubmissionId": "sub-2-run" } } }),
            "op-start-t2",
        ))
        .await
        .expect("start running turn");
    mixdog_rt::time::timeout(Duration::from_secs(5), started.notified()).await.expect("running turn started");

    // Preview back to Turn 1 while Turn 2 is still running: hand.txt must still advertise force_restorable.
    let preview = env.preview(&handle, &sub1).await;
    let hand = preview.files.iter().find(|f| f.path == "hand.txt").expect("hand.txt in preview");
    assert_eq!(hand.state, UndoFileState::NotRevertable);
    assert_eq!(hand.reason, Some(UndoFileReason::ChangedByUser));
    assert!(hand.force_restorable, "sealed Turn 1 hand-edited file must stay force_restorable while Turn 2 runs: {hand:?}");

    // Confirming with force_paths stops Turn 2, seals it, and restores hand.txt to Turn 1 start bytes.
    let resp = env
        .execute_with_force(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-force-running", false, &["hand.txt"])
        .await
        .expect("force execute during running turn");
    assert_eq!(resp.outcome, UndoOutcome::Committed, "{resp:?}");
    assert_eq!(resp.reverted_files, 1);
    assert_eq!(env.read_ws("hand.txt").as_deref(), Some("h0\n"));

    // Reapply recovers user's pre-undo bytes.
    let listed = handle
        .deps
        .turn_review
        .turn_changes(handle.id.as_str(), mixdog_core_api::turn_review::ChangesRead { checkpoint_id: sub1.clone(), patch: false, file: None })
        .await
        .expect("turn_changes");
    let rev = listed.get("revision").and_then(serde_json::Value::as_f64).unwrap();
    handle.deps.turn_review.reapply_turn_changes(handle.id.as_str(), &sub1, None, rev).await.expect("reapply sub1");
    assert_eq!(env.read_ws("hand.txt").as_deref(), Some("h1-user\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rollback_crash_window_does_not_lock_session() {
    use mixdog_core_api::turn_review::UndoToPointError;

    // Part A: crash after rollback restored workspace files, BEFORE abandoned receipt is persisted.
    // The operation manifest must still be on disk so restart completes rollback -> Abandoned -> reclaim,
    // never ManifestMissing -> NeedsAttention.
    {
        let mut env = UndoTestEnv::new();
        let wrapper = Arc::new(DelegatingTurnReview::new(Arc::new(test_review(&env.review_dir))));
        let mut parts = env.rig.deps_parts(env.rig.store.clone());
        parts.turn_review = wrapper.clone();
        env.directory = Arc::new(SessionDirectory::new(Arc::new(parts)));

        let handle = env.start_thread().await;
        env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
        env.run_turn(&handle, "t1", "sub-1").await;
        env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
        let sub2 = env.run_turn(&handle, "t2", "sub-2").await;
        let preview = env.preview(&handle, &sub2).await;

        // Force install to return Conflict after prepare so `abandon_with_rollback` runs with `files_prepared == true`.
        *wrapper.override_install.lock().unwrap() = Some(UndoToPointError::Conflict { path: "a.txt".into(), detail: "simulated install conflict".into() });
        arm_undo_crash(handle.id.as_str(), "op-d1-before-rcpt", UndoCrashPoint::AfterRollbackBeforeAbandonedReceipt);
        let err = env.execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-d1-before-rcpt").await;
        clear_undo_crash(handle.id.as_str(), "op-d1-before-rcpt");
        assert!(err.is_err(), "expected injected crash at AfterRollbackBeforeAbandonedReceipt, got {err:?}");
        assert_eq!(env.undo_ops_entries(), 1, "manifest must stay on disk until after abandoned receipt is persisted");

        let thread_id = handle.id.clone();
        drop(handle);
        let reopened = env.restart_and_reopen(&thread_id).await;
        wait_until(|| {
            reopened
                .cell
                .view
                .load_full()
                .state
                .pending_undo
                .as_ref()
                .and_then(|p| p.receipt.as_ref())
                .is_some_and(|r| matches!(r.outcome, UndoOutcome::Abandoned { .. }))
        })
        .await;
        let pending = reopened.cell.view.load_full().state.pending_undo.clone().expect("abandoned receipt");
        assert!(!super::undo::is_blocking(&pending), "session must not be locked after restart: {pending:?}");
        // The receipt is stored before the directory is reclaimed, so the reclaim lands after it.
        wait_until(|| env.undo_ops_entries() == 0).await;
        assert_eq!(env.read_ws("a.txt").as_deref(), Some("v2\n"));
        // Session must accept new work cleanly.
        // New work is admitted once the restart's recovery has let go of the session, after its receipt shows.
        wait_until(|| !reopened.cell.undo_blocking.load(std::sync::atomic::Ordering::SeqCst)).await;
        env.run_turn(&reopened, "t3-after-d1a", "sub-3").await;
    }

    // Part B: crash AFTER abandoned receipt is persisted, BEFORE reclaim.
    // Restart sees the already-settled Abandoned receipt and never locks the session in NeedsAttention.
    {
        let mut env = UndoTestEnv::new();
        let wrapper = Arc::new(DelegatingTurnReview::new(Arc::new(test_review(&env.review_dir))));
        let mut parts = env.rig.deps_parts(env.rig.store.clone());
        parts.turn_review = wrapper.clone();
        env.directory = Arc::new(SessionDirectory::new(Arc::new(parts)));

        let handle = env.start_thread().await;
        env.plan_edits("t1", vec![("a.txt", Some("v1\n"))]);
        env.run_turn(&handle, "t1", "sub-1").await;
        env.plan_edits("t2", vec![("a.txt", Some("v2\n"))]);
        let sub2 = env.run_turn(&handle, "t2", "sub-2").await;
        let preview = env.preview(&handle, &sub2).await;

        *wrapper.override_install.lock().unwrap() = Some(UndoToPointError::Conflict { path: "a.txt".into(), detail: "simulated install conflict".into() });
        arm_undo_crash(handle.id.as_str(), "op-d1-after-rcpt", UndoCrashPoint::AfterAbandonedReceiptBeforeReclaim);
        let err = env.execute(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-d1-after-rcpt").await;
        clear_undo_crash(handle.id.as_str(), "op-d1-after-rcpt");
        assert!(err.is_err(), "expected injected crash at AfterAbandonedReceiptBeforeReclaim, got {err:?}");

        let thread_id = handle.id.clone();
        drop(handle);
        let reopened = env.restart_and_reopen(&thread_id).await;
        let pending = reopened.cell.view.load_full().state.pending_undo.clone().expect("abandoned receipt");
        assert!(
            matches!(pending.receipt.as_ref().map(|r| &r.outcome), Some(UndoOutcome::Abandoned { .. })),
            "expected Abandoned receipt on restart, got {pending:?}"
        );
        assert!(!super::undo::is_blocking(&pending), "session must stay unlocked: {pending:?}");
        assert_eq!(env.read_ws("a.txt").as_deref(), Some("v2\n"));
        // New work is admitted once the restart's recovery has let go of the session, after its receipt shows.
        wait_until(|| !reopened.cell.undo_blocking.load(std::sync::atomic::Ordering::SeqCst)).await;
        env.run_turn(&reopened, "t3-after-d1b", "sub-3").await;
    }
}

fn evict_checkpoint_record(review_dir: &std::path::Path, session_id: &str, checkpoint_id: &str) {
    let changes_dir = review_dir.join("turn-snapshots").join("changes");
    let mut deleted = false;
    for entry in std::fs::read_dir(&changes_dir).expect("changes dir").flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
            continue;
        }
        let raw = std::fs::read_to_string(&path).expect("read jsonl");
        let lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
        let Some(first_raw) = lines.first() else { continue };
        let Ok(mut base) = serde_json::from_str::<serde_json::Value>(first_raw) else { continue };
        if base.get("sessionId").and_then(|v| v.as_str()) != Some(session_id) {
            continue;
        }
        if let Some(records) = base.get_mut("records").and_then(|v| v.as_array_mut()) {
            let before = records.len();
            records.retain(|r| r.get("checkpointId").and_then(|v| v.as_str()) != Some(checkpoint_id));
            if records.len() < before {
                deleted = true;
            }
        }
        let mut out_lines = vec![serde_json::to_string(&base).unwrap()];
        for delta_raw in &lines[1..] {
            let Ok(delta) = serde_json::from_str::<serde_json::Value>(delta_raw) else { continue };
            let cp = delta.pointer("/put/checkpointId").and_then(|v| v.as_str()).unwrap_or("");
            if cp == checkpoint_id {
                deleted = true;
                continue;
            }
            out_lines.push(delta_raw.to_string());
        }
        std::fs::write(&path, format!("{}\n", out_lines.join("\n"))).expect("write evicted jsonl");
    }
    assert!(deleted, "located and evicted checkpoint {checkpoint_id}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn force_restore_refuses_when_checkpoint_evicted_after_prepare() {
    use mixdog_core_api::turn_review::TurnReviewApi;
    use mixdog_core_api::turn_review::UndoToPointError;
    use mixdog_core_api::turn_review::UndoToPointRefusalReason;

    // Part A: checkpoint evicted after prepare and before install -> install fails with Refused
    // (RecordMissingOrEvicted), session abandons without committing, and hand-edited file stays intact.
    {
        let mut env = UndoTestEnv::new();
        let handle = env.start_thread().await;
        env.write_ws("hand.txt", "h0\n");
        env.plan_edits("t1", vec![("hand.txt", Some("h1\n"))]);
        let sub1 = env.run_turn(&handle, "t1", "sub-1").await;
        env.write_ws("hand.txt", "h1-user\n");

        let preview = env.preview(&handle, &sub1).await;
        arm_undo_crash(handle.id.as_str(), "op-d2-evict", UndoCrashPoint::AfterInstallingPersistedBeforeFiles);
        let err = env
            .execute_with_force(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-d2-evict", false, &["hand.txt"])
            .await;
        clear_undo_crash(handle.id.as_str(), "op-d2-evict");
        assert!(err.is_err(), "expected crash at AfterInstallingPersistedBeforeFiles");

        // Evict the turn change record for sub-1 after prepare while manifest is on disk.
        let thread_id = handle.id.clone();
        drop(handle);
        evict_checkpoint_record(&env.review_dir, thread_id.as_str(), &sub1);

        // Restart drives Installing -> install_undo_to_point must refuse rather than commit with no way back.
        let reopened = env.restart_and_reopen(&thread_id).await;
        wait_until(|| reopened.cell.view.load_full().state.pending_undo.as_ref().and_then(|p| p.receipt.as_ref()).is_some()).await;
        let pending = reopened.cell.view.load_full().state.pending_undo.clone().expect("settled receipt");
        assert!(
            matches!(
                pending.receipt.as_ref().map(|r| &r.outcome),
                Some(UndoOutcome::Abandoned { reason: UndoAbandonReason::FilesNotRevertable, paths, refusals, .. })
                    if paths.iter().any(|p| p == "hand.txt") && refusals.iter().any(|r| r.reason == UndoFileReason::RecordMissing)
            ),
            "evicted forced checkpoint must abandon with FilesNotRevertable(RecordMissing), never commit: {pending:?}"
        );
        assert_eq!(env.read_ws("hand.txt").as_deref(), Some("h1-user\n"), "hand-edited file must remain intact");
        assert_eq!(rows(&reopened).len(), 2, "conversation must not be cut when forced recovery cannot be preserved");
    }

    // Part B: even if workspace file already reached Desired before review reconciliation hits an evicted record,
    // install_undo_to_point must return Refused(RecordMissingOrEvicted) so rollback restores the hand edit.
    {
        let env = UndoTestEnv::new();
        let handle = env.start_thread().await;
        env.write_ws("hand.txt", "h0\n");
        env.plan_edits("t1", vec![("hand.txt", Some("h1\n"))]);
        let sub1 = env.run_turn(&handle, "t1", "sub-1").await;
        env.write_ws("hand.txt", "h1-user\n");

        let preview = env.preview(&handle, &sub1).await;
        arm_undo_crash(handle.id.as_str(), "op-d2-mid", UndoCrashPoint::AfterInstallingPersistedBeforeFiles);
        let err =
            env.execute_with_force(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-d2-mid", false, &["hand.txt"]).await;
        clear_undo_crash(handle.id.as_str(), "op-d2-mid");
        assert!(err.is_err());

        // Simulate file already overwritten to Desired before record eviction is noticed.
        env.write_ws("hand.txt", "h0\n");
        let thread_id = handle.id.clone();
        drop(handle);
        evict_checkpoint_record(&env.review_dir, thread_id.as_str(), &sub1);

        let fresh_review = Arc::new(test_review(&env.review_dir));
        let install_err = fresh_review.install_undo_to_point(thread_id.as_str(), "op-d2-mid").await.unwrap_err();
        assert!(
            matches!(
                install_err,
                UndoToPointError::Refused { ref refusals }
                    if refusals.iter().any(|r| r.reason == UndoToPointRefusalReason::RecordMissingOrEvicted && r.path.as_deref() == Some("hand.txt"))
            ),
            "install must refuse with RecordMissingOrEvicted when forced checkpoint is evicted: {install_err:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn force_restore_running_turn_touching_forced_file_lists_all_checkpoints_in_receipt() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;

    env.write_ws("hand.txt", "h0\n");
    env.plan_edits("t1", vec![("hand.txt", Some("h1\n"))]);
    let sub1 = env.run_turn(&handle, "t1", "sub-1").await;

    // Start Turn 2: it edits hand.txt (h1 -> h2) via tool, then stays running while user hand-edits h2 -> h2-hand.
    let edited = Arc::new(tokio::sync::Notify::new());
    let edited_run = edited.clone();
    let ws = env.ws.clone();
    let ws_text = env.ws_text.clone();
    *env.rig.runs.script.lock().unwrap() = Arc::new(move |run| {
        let edited = edited_run.clone();
        let ws = ws.clone();
        let ws_text = ws_text.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.review.start(&ws_text);
            let _ = run.review.ready().await;
            let full = ws.join("hand.txt");
            let before = ReviewContent::bytes(std::fs::read(&full).unwrap());
            std::fs::write(&full, "h2\n").unwrap();
            let after = ReviewContent::bytes(b"h2\n".to_vec());
            run.review
                .api()
                .record_tool_changes_with_modes(
                    run.thread.as_str(),
                    &ws_text,
                    vec![(
                        CallChange { path: plain_path(&full), new_path: None, before, after },
                        mixdog_core_api::turn_review::CallChangeModes { before_mode: Some(0o644), after_mode: Some(0o644), created_dirs: Vec::new() },
                    )],
                )
                .await;
            edited.notify_one();
            run.cancel.cancelled().await;
            RunOutcome::Interrupted
        })
    });

    handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-start-t2-d3", "input": { "prompt": "t2-running", "options": { "clientSubmissionId": "sub-2-run" } } }),
            "op-start-t2-d3",
        ))
        .await
        .expect("start running turn");
    mixdog_rt::time::timeout(Duration::from_secs(5), edited.notified()).await.expect("running turn edited hand.txt");

    // User hand-edits hand.txt while Turn 2 is still running.
    env.write_ws("hand.txt", "h2-hand\n");

    let preview = env.preview(&handle, &sub1).await;
    let hand = preview.files.iter().find(|f| f.path == "hand.txt").expect("hand.txt in preview");
    assert!(hand.force_restorable, "hand.txt must be force_restorable: {hand:?}");

    let resp = env
        .execute_with_force(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-d3-force", false, &["hand.txt"])
        .await
        .expect("force execute");
    assert_eq!(resp.outcome, UndoOutcome::Committed, "{resp:?}");
    assert_eq!(env.read_ws("hand.txt").as_deref(), Some("h0\n"));

    // Receipt must name the forced file AND both checkpoints oldest-first (including the stopped running turn!).
    assert_eq!(
        resp.forced_files,
        vec![mixdog_app_protocol::v2::thread::UndoForcedFile { path: "hand.txt".into(), checkpoints: vec![sub1.clone(), "sub-2-run".into()] }],
        "receipt.forced_files must include the stopped running turn checkpoint where forced recovery landed"
    );

    // Reapplying the receipt's checkpoints in order restores the user's hand-edited bytes.
    for cp in &resp.forced_files[0].checkpoints {
        let listed = handle
            .deps
            .turn_review
            .turn_changes(handle.id.as_str(), mixdog_core_api::turn_review::ChangesRead { checkpoint_id: cp.clone(), patch: false, file: None })
            .await
            .expect("turn_changes");
        let rev = listed.get("revision").and_then(serde_json::Value::as_f64).unwrap();
        handle.deps.turn_review.reapply_turn_changes(handle.id.as_str(), cp, Some("hand.txt"), rev).await.expect("reapply");
    }
    assert_eq!(env.read_ws("hand.txt").as_deref(), Some("h2-hand\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forced_files_receipt_survives_next_turn_and_restart_for_any_device() {
    let mut env = UndoTestEnv::new_with_named_devices();
    let handle = env.start_thread().await;

    env.write_ws("hand.txt", "h0\n");
    env.plan_edits("t1", vec![("hand.txt", Some("h1\n"))]);
    let sub1 = env.run_turn(&handle, "t1", "sub-1").await;
    env.write_ws("hand.txt", "h1-user\n");

    let preview = env.preview(&handle, &sub1).await;
    let params = json!({
        "threadId": handle.id,
        "position": preview.position,
        "previewToken": preview.preview_token,
        "mode": UndoMode::ConversationAndFiles,
        "opId": "op-d4-force",
        "forcePaths": ["hand.txt"],
    });
    let Reply::Value(val) = handle.request(UndoTestEnv::request_from(ConnectionId(1), "thread/undo", params, "op-d4-force")).await.expect("force execute")
    else {
        panic!("thread/undo returns value");
    };
    let resp: ThreadUndoResponse = serde_json::from_value(val).expect("ThreadUndoResponse");
    assert_eq!(resp.outcome, UndoOutcome::Committed);
    assert_eq!(resp.forced_files, vec![mixdog_app_protocol::v2::thread::UndoForcedFile { path: "hand.txt".into(), checkpoints: vec![sub1.clone()] }]);

    // Device 1 (same device) starts a new turn: cut_position and restored_prompt clear, but forced_files stays!
    handle
        .request(UndoTestEnv::request_from(
            ConnectionId(1),
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-sub-next-1", "input": { "prompt": "next-prompt-d1", "options": { "clientSubmissionId": "sub-next-1" } } }),
            "op-sub-next-1",
        ))
        .await
        .expect("turn/start d1");
    wait_until(|| settled_idle(&handle)).await;
    caught_up(&handle).await;
    let after_same = handle.cell.view.load_full().state.pending_undo.clone().expect("pendingUndo kept for forced_files");
    let rcpt_same = after_same.receipt.as_ref().expect("receipt kept");
    assert!(rcpt_same.cut_position.is_none(), "cut_position must clear on next turn");
    assert!(rcpt_same.restored_prompt.is_none(), "restored_prompt must clear when same device sends a turn");
    assert_eq!(
        rcpt_same.forced_files,
        vec![mixdog_app_protocol::v2::thread::UndoForcedFile { path: "hand.txt".into(), checkpoints: vec![sub1.clone()] }],
        "forced_files must survive the next prompt"
    );

    // Device 2 starts another turn and we restart: forced_files is still present for any device!
    handle
        .request(UndoTestEnv::request_from(
            ConnectionId(2),
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-sub-next-2", "input": { "prompt": "next-prompt-d2", "options": { "clientSubmissionId": "sub-next-2" } } }),
            "op-sub-next-2",
        ))
        .await
        .expect("turn/start d2");
    wait_until(|| settled_idle(&handle)).await;
    caught_up(&handle).await;
    let thread_id = handle.id.clone();
    drop(handle);
    let reopened = env.restart_and_reopen_with_named_devices(&thread_id).await;
    let pending = reopened.cell.view.load_full().state.pending_undo.clone().expect("pendingUndo survives restart");
    let rcpt = pending.receipt.as_ref().expect("receipt survives restart");
    assert_eq!(
        rcpt.forced_files,
        vec![mixdog_app_protocol::v2::thread::UndoForcedFile { path: "hand.txt".into(), checkpoints: vec![sub1.clone()] }],
        "forced_files must survive subsequent turns and restarts for any device"
    );
    let listed = reopened
        .deps
        .turn_review
        .turn_changes(reopened.id.as_str(), mixdog_core_api::turn_review::ChangesRead { checkpoint_id: sub1.clone(), patch: false, file: None })
        .await
        .expect("turn_changes");
    let rev = listed.get("revision").and_then(serde_json::Value::as_f64).unwrap();
    reopened.deps.turn_review.reapply_turn_changes(reopened.id.as_str(), &sub1, Some("hand.txt"), rev).await.expect("reapply");
    assert_eq!(env.read_ws("hand.txt").as_deref(), Some("h1-user\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_queued_followup_without_provenance_is_previewed_and_discarded() {
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::record::DequeueReason;
    use mixdog_store::schema::record::QueueAction;
    use mixdog_store::schema::record::QueueRecord;
    use mixdog_store::schema::record::Record;

    let mut env = UndoTestEnv::new();
    let handle = env.start_thread().await;
    env.run_turn(&handle, "t1", "sub-1").await;
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    let thread_id = handle.id.clone();
    drop(handle);

    // Append a legacy queued user follow-up saved without queuedAtOrdinal or queuedDuringTurn.
    let qid: mixdog_store::schema::bounded::Id = "q-legacy-1".try_into().unwrap();
    let legacy_entry = json!({
        "message": "legacy queued follow-up",
        "options": {},
        "priority": "later",
        "heldByStop": true
    });
    env.rig.store.append_record(
        &thread_id,
        Record::Queue(QueueRecord { qid, action: QueueAction::Enqueue, reason: None, op: None, entry: Some(Slot::Inline(legacy_entry)) }),
    );

    let reopened = env.restart_and_reopen(&thread_id).await;
    let preview = env.preview(&reopened, &sub2).await;
    assert_eq!(preview.discarded_queued_messages.count, 1, "legacy queued follow-up must be previewed as discarded: {:?}", preview.discarded_queued_messages);
    assert_eq!(preview.discarded_queued_messages.texts, vec!["legacy queued follow-up"]);

    let resp = env
        .execute(&reopened, &preview.position, &preview.preview_token, UndoMode::ConversationOnly, "op-d5-legacy-q")
        .await
        .expect("undo with legacy queued follow-up");
    assert_eq!(resp.outcome, UndoOutcome::Committed, "{resp:?}");
    let dequeued = env.rig.store.records(&thread_id).into_iter().any(|(_, r)| {
        matches!(
            r,
            Record::Queue(QueueRecord { qid, action: QueueAction::Dequeue, reason: Some(DequeueReason::Cancelled), .. })
                if qid.as_str() == "q-legacy-1"
        )
    });
    assert!(dequeued, "legacy queued follow-up must be dequeued (Cancelled) on undo commit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forced_files_receipt_comes_from_prepare_even_when_hand_edit_lands_after_preview() {
    let mut env = UndoTestEnv::new();
    let wrapper = Arc::new(DelegatingTurnReview::new(Arc::new(test_review(&env.review_dir))));
    let mut parts = env.rig.deps_parts(env.rig.store.clone());
    parts.turn_review = wrapper.clone();
    env.directory = Arc::new(SessionDirectory::new(Arc::new(parts)));

    let handle = env.start_thread().await;
    env.write_ws("late.txt", "v0\n");
    env.plan_edits("t1", vec![("late.txt", Some("v1\n"))]);
    let sub1 = env.run_turn(&handle, "t1", "sub-1").await;

    // Preview sees late.txt as cleanly revertable (not hand-edited yet).
    let preview = env.preview(&handle, &sub1).await;

    // Hand edit lands right before prepare_undo_to_point runs (absent during every preview).
    let ws_late = env.ws.join("late.txt");
    *wrapper.before_prepare.lock().unwrap() = Some(Box::new(move || {
        std::fs::write(&ws_late, "hand-edit-after-preview\n").unwrap();
    }));

    let resp = env
        .execute_with_force(&handle, &preview.position, &preview.preview_token, UndoMode::ConversationAndFiles, "op-late-force", true, &[])
        .await
        .expect("forced undo");
    assert_eq!(resp.outcome, UndoOutcome::Committed, "{resp:?}");
    assert_eq!(env.read_ws("late.txt").as_deref(), Some("v0\n"), "prepare must have force-restored late.txt");
    assert_eq!(
        resp.forced_files,
        vec![mixdog_app_protocol::v2::thread::UndoForcedFile { path: "late.txt".into(), checkpoints: vec![sub1.clone()] }],
        "receipt must be built from prepare's forced recovery entries even when the hand edit landed after preview"
    );

    let listed = handle
        .deps
        .turn_review
        .turn_changes(handle.id.as_str(), mixdog_core_api::turn_review::ChangesRead { checkpoint_id: sub1.clone(), patch: false, file: None })
        .await
        .expect("turn_changes");
    let rev = listed.get("revision").and_then(serde_json::Value::as_f64).unwrap();
    handle.deps.turn_review.reapply_turn_changes(handle.id.as_str(), &sub1, Some("late.txt"), rev).await.expect("reapply");
    assert_eq!(env.read_ws("late.txt").as_deref(), Some("hand-edit-after-preview\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forced_files_offer_survives_second_undo_rewind_and_clear() {
    let mut env = UndoTestEnv::new();
    let handle = env.start_thread().await;

    env.write_ws("a.txt", "a0\n");
    env.write_ws("b.txt", "b0\n");
    env.write_ws("c.txt", "c0\n");

    env.plan_edits("t1", vec![("a.txt", Some("a1\n"))]);
    env.run_turn(&handle, "t1", "sub-1").await;
    env.plan_edits("t2", vec![("b.txt", Some("b1\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;
    env.plan_edits("t3", vec![("c.txt", Some("c1\n"))]);
    let sub3 = env.run_turn(&handle, "t3", "sub-3").await;
    env.write_ws("c.txt", "c1-hand\n");

    // Undo #1 force-restores c.txt.
    let preview1 = env.preview(&handle, &sub3).await;
    let resp1 = env
        .execute_with_force(&handle, &preview1.position, &preview1.preview_token, UndoMode::ConversationAndFiles, "op-f3-undo1", false, &["c.txt"])
        .await
        .expect("first forced undo");
    assert_eq!(resp1.outcome, UndoOutcome::Committed);
    let expected = vec![mixdog_app_protocol::v2::thread::UndoForcedFile { path: "c.txt".into(), checkpoints: vec![sub3.clone()] }];
    assert_eq!(resp1.forced_files, expected);

    // Second undo reverts Turn 2 cleanly: must carry forward c.txt's still-recoverable forced entry.
    let preview2 = env.preview(&handle, &sub2).await;
    let resp2 = env.execute(&handle, &preview2.position, &preview2.preview_token, UndoMode::ConversationAndFiles, "op-f3-undo2").await.expect("second undo");
    assert_eq!(resp2.outcome, UndoOutcome::Committed);
    assert_eq!(resp2.forced_files, expected, "second undo must not drop prior recoverable forced_files");

    // Start another turn, then rewind: forced_files offer must remain reachable.
    env.run_turn(&handle, "t4", "sub-4").await;
    let target_iid = user_position_at(&handle, 1);
    handle
        .request(request("thread/rewind", json!({ "threadId": handle.id, "opId": "op-f3-rw", "itemId": target_iid }), "op-f3-rw"))
        .await
        .expect("thread/rewind");
    caught_up(&handle).await;
    let after_rewind = handle.cell.view.load_full().state.pending_undo.clone().expect("pendingUndo kept after rewind");
    assert_eq!(
        after_rewind.receipt.as_ref().map(|r| r.forced_files.clone()).unwrap_or_default(),
        expected,
        "thread/rewind must not drop recoverable forced_files"
    );

    // Clear the conversation: forced_files offer must still remain reachable across restart.
    handle.request(request("thread/clear", json!({ "threadId": handle.id, "opId": "op-f3-clr" }), "op-f3-clr")).await.expect("thread/clear");
    caught_up(&handle).await;
    let thread_id = handle.id.clone();
    drop(handle);

    let reopened = env.restart_and_reopen(&thread_id).await;
    let after_clear = reopened.cell.view.load_full().state.pending_undo.clone().expect("pendingUndo kept after clear and restart");
    assert_eq!(
        after_clear.receipt.as_ref().map(|r| r.forced_files.clone()).unwrap_or_default(),
        expected,
        "thread/clear must not drop recoverable forced_files"
    );

    // User can still reapply their displaced hand edits to c.txt from the preserved receipt.
    let listed = reopened
        .deps
        .turn_review
        .turn_changes(reopened.id.as_str(), mixdog_core_api::turn_review::ChangesRead { checkpoint_id: sub3.clone(), patch: false, file: None })
        .await
        .expect("turn_changes");
    let rev = listed.get("revision").and_then(serde_json::Value::as_f64).unwrap();
    reopened.deps.turn_review.reapply_turn_changes(reopened.id.as_str(), &sub3, Some("c.txt"), rev).await.expect("reapply");
    assert_eq!(env.read_ws("c.txt").as_deref(), Some("c1-hand\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_later_undo_of_the_same_file_keeps_the_earlier_hand_edits_reappliable_and_its_receipt_its_own() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;

    env.write_ws("x.txt", "a\n");
    env.plan_edits("t1", vec![("x.txt", Some("b\n"))]);
    let sub1 = env.run_turn(&handle, "t1", "sub-1").await;
    env.write_ws("x.txt", "h\n");

    let preview1 = env.preview(&handle, &sub1).await;
    let resp1 = env
        .execute_with_force(&handle, &preview1.position, &preview1.preview_token, UndoMode::ConversationAndFiles, "op-same-1", false, &["x.txt"])
        .await
        .expect("forced undo");
    let expected = vec![mixdog_app_protocol::v2::thread::UndoForcedFile { path: "x.txt".into(), checkpoints: vec![sub1.clone()] }];
    assert_eq!(resp1.forced_files, expected);
    assert_eq!(env.read_ws("x.txt").as_deref(), Some("a\n"));

    env.plan_edits("t2", vec![("x.txt", Some("c\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;
    let preview2 = env.preview(&handle, &sub2).await;
    let resp2 = env.execute(&handle, &preview2.position, &preview2.preview_token, UndoMode::ConversationAndFiles, "op-same-2").await.expect("second undo");
    assert_eq!(resp2.outcome, UndoOutcome::Committed);
    assert_eq!(env.read_ws("x.txt").as_deref(), Some("a\n"));
    assert_eq!(resp2.forced_files, expected, "the later turn's checkpoint must not be put ahead of the one holding the hand edits");

    env.run_turn(&handle, "t3", "sub-3").await;
    let pending = handle.cell.view.load_full().state.pending_undo.clone().expect("pendingUndo kept while forced files are recoverable");
    let receipt = pending.receipt.expect("receipt");
    assert_eq!(pending.op_id.as_str(), "op-same-2");
    assert_eq!(receipt.outcome, resp2.outcome);
    assert_eq!(receipt.removed_turns, resp2.removed_turns, "the kept receipt still reports what its operation did");
    assert_eq!(receipt.reverted_files, resp2.reverted_files);
    assert_eq!(receipt.forced_files, expected);
    assert!(receipt.cut_position.is_none(), "the cut marker goes once new work starts");

    let listed = handle
        .deps
        .turn_review
        .turn_changes(handle.id.as_str(), mixdog_core_api::turn_review::ChangesRead { checkpoint_id: sub1.clone(), patch: false, file: None })
        .await
        .expect("turn_changes");
    let rev = listed.get("revision").and_then(serde_json::Value::as_f64).unwrap();
    handle.deps.turn_review.reapply_turn_changes(handle.id.as_str(), &sub1, Some("x.txt"), rev).await.expect("reapply");
    assert_eq!(env.read_ws("x.txt").as_deref(), Some("h\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_undo_reaching_further_back_puts_its_older_checkpoints_ahead_of_the_carried_hand_edits() {
    let env = UndoTestEnv::new();
    let handle = env.start_thread().await;

    env.write_ws("x.txt", "a\n");
    env.plan_edits("t1", vec![("x.txt", Some("b\n"))]);
    let sub1 = env.run_turn(&handle, "t1", "sub-1").await;
    env.plan_edits("t2", vec![("x.txt", Some("c\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;
    env.write_ws("x.txt", "h\n");

    let preview_a = env.preview(&handle, &sub2).await;
    let resp_a = env
        .execute_with_force(&handle, &preview_a.position, &preview_a.preview_token, UndoMode::ConversationAndFiles, "op-back-a", false, &["x.txt"])
        .await
        .expect("forced undo of turn 2");
    assert_eq!(resp_a.forced_files, vec![mixdog_app_protocol::v2::thread::UndoForcedFile { path: "x.txt".into(), checkpoints: vec![sub2.clone()] }]);
    assert_eq!(env.read_ws("x.txt").as_deref(), Some("b\n"));

    let preview_b = env.preview(&handle, &sub1).await;
    let resp_b =
        env.execute(&handle, &preview_b.position, &preview_b.preview_token, UndoMode::ConversationAndFiles, "op-back-b").await.expect("undo of turn 1");
    assert_eq!(resp_b.outcome, UndoOutcome::Committed);
    assert_eq!(env.read_ws("x.txt").as_deref(), Some("a\n"));
    assert_eq!(
        resp_b.forced_files,
        vec![mixdog_app_protocol::v2::thread::UndoForcedFile { path: "x.txt".into(), checkpoints: vec![sub1.clone(), sub2.clone()] }],
        "turn 1 must be reapplied before the checkpoint holding the hand edits"
    );

    for checkpoint in &resp_b.forced_files[0].checkpoints {
        let listed = handle
            .deps
            .turn_review
            .turn_changes(handle.id.as_str(), mixdog_core_api::turn_review::ChangesRead { checkpoint_id: checkpoint.clone(), patch: false, file: None })
            .await
            .expect("turn_changes");
        let rev = listed.get("revision").and_then(serde_json::Value::as_f64).unwrap();
        handle.deps.turn_review.reapply_turn_changes(handle.id.as_str(), checkpoint, Some("x.txt"), rev).await.expect("reapply");
    }
    assert_eq!(env.read_ws("x.txt").as_deref(), Some("h\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_cleanup_of_older_undo_does_not_overwrite_newer_undo_marker() {
    let mut env = UndoTestEnv::new();
    let handle = env.start_thread().await;
    let thread_id = handle.id.clone();

    env.plan_edits("t1", vec![("a.txt", Some("a1\n"))]);
    let sub1 = env.run_turn(&handle, "t1", "sub-1").await;
    env.plan_edits("t2", vec![("b.txt", Some("b1\n"))]);
    let sub2 = env.run_turn(&handle, "t2", "sub-2").await;

    // Undo A commits and crashes right before reclaim, leaving op-a settled with files_prepared = true.
    let preview_a = env.preview(&handle, &sub2).await;
    arm_undo_crash(thread_id.as_str(), "op-f4-a", UndoCrashPoint::AfterCutBeforeReclaim);
    let _ = env
        .execute(&handle, &preview_a.position, &preview_a.preview_token, UndoMode::ConversationAndFiles, "op-f4-a")
        .await
        .expect_err("injected crash before reclaim of op-f4-a");
    clear_undo_crash(thread_id.as_str(), "op-f4-a");
    drop(handle);

    // Reopen with a gated TurnReview that pauses op-f4-a's settled reclaim mid-flight and then
    // returns a declined reclaim (which would write NeedsAttention for op-f4-a if unguarded).
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let wrapper = Arc::new(DelegatingTurnReview::new(Arc::new(test_review(&env.review_dir))));
    *wrapper.reclaim_gate.lock().unwrap() = Some(ReclaimGate {
        op_id: "op-f4-a".to_owned(),
        entered: entered_tx,
        release: release_rx,
        outcome: mixdog_core_api::turn_review::UndoReclaimOutcome {
            operation_id: "op-f4-a".to_owned(),
            removed_operation_dir: false,
            removed_workspace_artifacts: 0,
            workspace_verified: false,
            preserved_artifacts: vec!["b.txt".to_owned()],
        },
    });
    env.directory.shutdown().await;
    let mut parts = env.rig.deps_parts(env.rig.store.clone());
    parts.turn_review = wrapper;
    env.directory = Arc::new(SessionDirectory::new(Arc::new(parts)));
    let reopened = env.directory.open_handle(&thread_id, &CallContext::internal("restart-f4")).await.expect("reopen");
    let resume = request("thread/resume", json!({ "threadId": thread_id, "window": { "lastItems": 50 } }), "op-resume-f4");
    let Reply::Subscribe(_) = reopened.request(resume).await.expect("thread/resume") else {
        panic!("thread/resume subscribes");
    };

    // Wait until restart cleanup of op-f4-a is actively running inside reclaim_undo_to_point.
    entered_rx.await.expect("op-f4-a reclaim entered");

    // Meanwhile, a newer undo B runs and commits on the same thread.
    let preview_b = env.preview(&reopened, &sub1).await;
    let resp_b =
        env.execute(&reopened, &preview_b.position, &preview_b.preview_token, UndoMode::ConversationAndFiles, "op-f4-b").await.expect("newer undo B succeeds");
    assert_eq!(resp_b.outcome, UndoOutcome::Committed, "{resp_b:?}");

    // Release op-f4-a's stale reclaim and wait for its background task to finish its persist round-trip.
    let refs_before_release = Arc::strong_count(&reopened.deps);
    release_tx.send(()).expect("release op-f4-a reclaim");
    wait_until(|| Arc::strong_count(&reopened.deps) < refs_before_release).await;
    caught_up(&reopened).await;

    // Newer undo B's durable marker must remain intact and the thread must stay unlocked.
    let pending = reopened.cell.view.load_full().state.pending_undo.clone().expect("op-f4-b marker intact");
    assert_eq!(pending.op_id.as_str(), "op-f4-b", "stale cleanup of op-f4-a must not overwrite op-f4-b: {pending:?}");
    assert!(!super::undo::is_blocking(&pending), "thread must not be locked by stale op-f4-a cleanup: {pending:?}");
    assert_eq!(pending.receipt.as_ref().map(|r| &r.outcome), Some(&UndoOutcome::Committed));

    // Marker survives another restart as op-f4-b.
    drop(reopened);
    let reopened2 = env.restart_and_reopen(&thread_id).await;
    let persisted = reopened2.cell.view.load_full().state.pending_undo.clone().expect("op-f4-b persists across restart");
    assert_eq!(persisted.op_id.as_str(), "op-f4-b");
    assert!(!super::undo::is_blocking(&persisted));
}
