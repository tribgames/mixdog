//! End-to-end regression tests for automatic session deletion checkpoint-purge authorization,
//! durable handoff across restarts/forks/boot purges, policy gating, and busy cleanup retries.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test fixture setup and tempdir inspection")]

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_core_api::CallContext;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::DomainService;
use mixdog_core_api::Reply;
use mixdog_core_api::ThreadDirectory;
use mixdog_core_api::ThreadHandle;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::OpId;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::mock::MockFeed;
use mixdog_core_api::mock::MockLimits;
use mixdog_core_api::mock::MockStatePublisher;
use mixdog_core_api::service::Admit as DomainAdmit;
use mixdog_core_api::turn_review::AgentReview;
use mixdog_core_api::turn_review::CallChange;
use mixdog_core_api::turn_review::ChangesRead;
use mixdog_core_api::turn_review::Reply as ReviewReply;
use mixdog_core_api::turn_review::ReviewError;
use mixdog_core_api::turn_review::ReviewRead;
use mixdog_core_api::turn_review::TurnOpen;
use mixdog_core_api::turn_review::TurnReviewApi;
use mixdog_core_api::turn_review::TurnToken;
use mixdog_core_config::config::Config;
use mixdog_core_config::config::ConfigLanes;
use mixdog_core_domains::domains::Domains;
use mixdog_core_domains::domains::DomainsBuilder;
use mixdog_protocol::ConfigWriteMode;
use mixdog_rt::CancellationToken;
use mixdog_rt::LaneToken;
use mixdog_store::archive_state::ArchiveStates;
use mixdog_store::sqlite::SqliteStore;
use mixdog_store::state::CoreState;
use serde_json::Value;
use serde_json::json;

use mixdog_store::schema::record::Record;

use super::*;
use crate::session::archive_trees::Mark;
use crate::session::delete::JUDGED_HOLDS;
use crate::session::seams::CommitRecord;
use crate::session::seams::EncodedRecord;
use crate::session::seams::ThreadStore;
use crate::session::store::StoreThreads;
use crate::session::testing::Rig;
use crate::session::testing::lock;
use crate::session::tests::echo;
use crate::session::tests::request;
use crate::session::thread_settings::ArchiveStamps;
use crate::session::thread_settings::ArchivedWorktrees;

const NOW: f64 = 1_800_000_000_000.0;
const DAY_MS_I64: i64 = 24 * 60 * 60 * 1000;

fn days_ago(days: f64) -> f64 {
    NOW - days * DAY_MS
}

fn reply_value(reply: Reply) -> Value {
    match reply {
        Reply::Value(value) => value,
        other => panic!("expected Reply::Value, got {other:?}"),
    }
}

#[derive(Default)]
struct SpyReview {
    purged: Mutex<Vec<String>>,
    fail_for: Mutex<HashSet<String>>,
}

impl SpyReview {
    fn take_purged(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.purged))
    }

    fn purged(&self) -> Vec<String> {
        lock(&self.purged).clone()
    }

    fn fail(&self, id: &str) {
        lock(&self.fail_for).insert(id.to_owned());
    }

    fn clear_fail(&self, id: &str) {
        lock(&self.fail_for).remove(id);
    }
}

#[async_trait]
impl TurnReviewApi for SpyReview {
    async fn record_call(&self, _: &str, _: &str, _: &str, _: Vec<CallChange>) {}
    async fn record_tool_changes(&self, _: &str, _: &str, _: Vec<CallChange>) {}
    fn take_call_diff(&self, _: &str) -> Option<String> {
        None
    }
    fn note_change(&self, _: Option<&[String]>) {}
    async fn begin_turn(&self, _: &str, _: &str, _: TurnOpen) -> Option<TurnToken> {
        None
    }
    fn close_turn(&self, _: &str, _: &str) {}
    async fn complete_turn(&self, _: &str, _: Option<&TurnToken>) -> bool {
        false
    }
    fn begin_agent_review(&self, _: &str, _: &str, _: &str, _: &str) -> Option<Box<dyn AgentReview>> {
        None
    }
    fn forget_session(&self, _: &str) {}
    async fn purge_session_checkpoints(&self, session_id: &str) -> Result<(), ReviewError> {
        if lock(&self.fail_for).contains(session_id) {
            return Err(ReviewError::new(format!("checkpoint store busy for {session_id}")));
        }
        lock(&self.purged).push(session_id.to_owned());
        Ok(())
    }
    async fn turn_review_diff(&self, _: &str, _: &str, _: ReviewRead) -> ReviewReply {
        Default::default()
    }
    async fn turn_review_file_patch(&self, _: &str, _: &str, _: &str) -> ReviewReply {
        Default::default()
    }
    async fn session_review_diff(&self, _: &str, _: &str) -> ReviewReply {
        Default::default()
    }
    async fn session_review_file_patch(&self, _: &str, _: &str, _: &str, _: &str) -> ReviewReply {
        Default::default()
    }
    async fn revert_turn_review(&self, _: &str, _: &str, _: &str) -> Result<ReviewReply, ReviewError> {
        Ok(Default::default())
    }
    async fn revert_turn_review_file(&self, _: &str, _: &str, _: &str, _: &str) -> Result<ReviewReply, ReviewError> {
        Ok(Default::default())
    }
    async fn turn_changes(&self, _: &str, _: ChangesRead) -> Result<ReviewReply, ReviewError> {
        Ok(Default::default())
    }
    async fn revert_turn_changes(&self, _: &str, _: &str, _: Option<&str>, _: f64) -> Result<ReviewReply, ReviewError> {
        Ok(Default::default())
    }
    async fn reapply_turn_changes(&self, _: &str, _: &str, _: Option<&str>, _: f64) -> Result<ReviewReply, ReviewError> {
        Ok(Default::default())
    }
    async fn clear_change_history(&self, _: &str) -> Result<ReviewReply, ReviewError> {
        Ok(Default::default())
    }
}

struct StubWorktreeService {
    held: Arc<Mutex<HashSet<String>>>,
}

#[async_trait]
impl DomainService for StubWorktreeService {
    fn methods(&self) -> &'static [&'static str] {
        &["thread/getSessionWorktreeWork"]
    }

    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        let held = lock(&self.held);
        let ids: Vec<String> = req
            .params
            .pointer("/input/sessionIds")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|id| held.contains(*id))
            .map(str::to_owned)
            .collect();
        Ok(Reply::Value(json!({ "sessionIds": ids })))
    }

    fn notify(&self, _: Method, _: Value, _: ConnectionId) -> DomainAdmit {
        DomainAdmit::Accepted
    }
}

struct NoopArchivedWorktrees;

#[async_trait]
impl ArchivedWorktrees for NoopArchivedWorktrees {
    async fn set_archived(&self, _: &[String], _: bool) -> Result<(), String> {
        Ok(())
    }
}

struct RealWorld {
    data_dir: PathBuf,
    _rig: Rig,
    state: CoreState,
    archive: Arc<ArchiveStates>,
    index: SqliteStore,
    threads: Arc<StoreThreads>,
    directory: Arc<SessionDirectory>,
    config: Config,
    host: Arc<DirectoryAutoRetention>,
    logs: Arc<Mutex<Vec<String>>>,
}

impl RealWorld {
    async fn open(data_dir: PathBuf, config_path: PathBuf, review: Arc<SpyReview>, worktree_held: Arc<Mutex<HashSet<String>>>) -> Self {
        let tokens = mixdog_rt::testing::tokens();
        let root = data_dir.clone();
        let index = tokens
            .maintenance_io
            .submit(&CancellationToken::new(), move |lane| SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root))
            .expect("lane")
            .await
            .expect("job ran")
            .expect("sqlite index");
        let (state, _) = CoreState::open(tokens.sqlite_writer_thread, tokens.interactive_io, &data_dir.join("core.sqlite")).expect("core state");
        let archive = ArchiveStates::open(state.clone()).await.expect("archive states");
        archive.bind_index(&index).await.expect("bind archive");

        let threads = Arc::new(
            StoreThreads::over_data_dir(&data_dir, index.clone(), Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()), tokens.maintenance_io)
                .await
                .expect("store threads"),
        );

        let mut rig = Rig::new();
        rig.clock.0.store(NOW as u64, std::sync::atomic::Ordering::SeqCst);
        rig.archive = archive.clone();
        rig.set_script(echo());
        let mut parts = rig.deps_parts(threads.clone());
        parts.turn_review = review.clone();
        let directory = Arc::new(SessionDirectory::new(Arc::new(parts)));

        let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
        let (config, _) = Config::open(&config_path, Arc::new(MockStatePublisher::default()), lanes).await.expect("config");

        let mut builder = DomainsBuilder::new();
        builder.register(Arc::new(StubWorktreeService { held: worktree_held.clone() })).expect("register worktree service");
        let domains: Arc<Domains> = Arc::new(builder.build());

        let feed = Arc::new(MockFeed::new("app".into(), mixdog_core_api::mock::epoch(1), Arc::new(mixdog_core_api::mock::EchoView), MockLimits::default()));
        let agent_only = Arc::new(crate::session::thread_settings_rig::AgentOnly(Mutex::default(), directory.clone()));
        let trees = Arc::new(ArchiveTrees::new(
            directory.clone(),
            agent_only,
            Arc::new(mixdog_core_base::state::SectionFeedState::new(feed)),
            Arc::new(NoopArchivedWorktrees),
            Arc::new(ArchiveStamps::default()),
        ));

        let record = Arc::new(ConfigArchiveRetention::new(config.clone(), Arc::new(|| NOW as i64 - 200 * DAY_MS_I64)));
        let logs: Arc<Mutex<Vec<String>>> = Arc::default();
        let log_sink = logs.clone();
        let host = DirectoryAutoRetention::new(
            directory.clone(),
            Arc::new(index.clone()),
            config.clone(),
            record,
            domains,
            trees,
            Arc::new(move |line: &str| lock(&log_sink).push(line.to_owned())),
        );

        Self { data_dir, _rig: rig, state, archive, index, threads, directory, config, host, logs }
    }

    async fn create_archived(&self, id: &str, archived_days_ago: f64, favorite: bool) {
        let mut header = serde_json::Map::new();
        header.insert("title".into(), json!(id));
        header.insert("createdAt".into(), json!(days_ago(120.0) as i64));
        header.insert("lastUsedAt".into(), json!(days_ago(90.0) as i64));
        header.insert("updatedAt".into(), json!(days_ago(90.0) as i64));
        header.insert("archivedAt".into(), json!(days_ago(archived_days_ago) as i64));
        if favorite {
            header.insert("favoriteAt".into(), json!(days_ago(10.0) as i64));
        }
        let tid = ThreadId::from(id);
        self.directory.create_with_id(tid.clone(), header.clone(), json!({})).await.expect("create");
        let stamp = days_ago(archived_days_ago);
        let _ = self.directory.mark_archived(id, &header, Mark::Archive(Box::new(move || stamp))).await.expect("mark archived");
        self.threads.projected().await;
        self.directory.release(&tid).await;
        self.directory.unload_settled(&tid).await;
    }

    async fn create_idle_unarchived(&self, id: &str, idle_days: f64) {
        let mut header = serde_json::Map::new();
        header.insert("title".into(), json!(id));
        header.insert("createdAt".into(), json!(days_ago(idle_days + 10.0) as i64));
        header.insert("lastUsedAt".into(), json!(days_ago(idle_days) as i64));
        header.insert("updatedAt".into(), json!(days_ago(idle_days) as i64));
        let tid = ThreadId::from(id);
        self.directory.create_with_id(tid.clone(), header, json!({})).await.expect("create");
        self.threads.projected().await;
        self.directory.release(&tid).await;
        self.directory.unload_settled(&tid).await;
    }

    async fn create_logged_session(&self, id: &str, log_id: &str, base: Option<Value>, header: Value, rows: Vec<CommitRecord>) {
        let mut session = json!({
            "k": "session",
            "v": 2,
            "id": id,
            "log_id": log_id,
            "header": { "inline": header }
        });
        if let Some(base) = base {
            session["base"] = base;
        }
        let session = commit_record(session);
        let threads = self.threads.clone();
        let tid = ThreadId::from(id);
        let retired = mixdog_rt::testing::tokens()
            .durability_io
            .submit(&CancellationToken::new(), move |lane| {
                let (mut log, _) = ThreadStore::create_log(&*threads, lane, &tid, &session).expect("create_log");
                if !rows.is_empty() {
                    log.commit(lane, &rows).expect("commit");
                }
                log.retire(lane)
            })
            .expect("lane")
            .await
            .expect("job ran");
        retired.await.expect("retire");
        self.threads.projected().await;
    }

    async fn run_pass(&self) -> Option<Report> {
        self.run_pass_with(&CancellationToken::new()).await
    }

    async fn run_pass_with(&self, cancel: &CancellationToken) -> Option<Report> {
        let clock = || NOW;
        run_pass(self.host.as_ref(), &clock, cancel, &Arc::default(), Control { idle: None, pending: &mut HashSet::new() }).await.expect("run_pass")
    }

    async fn pending_markers(&self) -> Vec<String> {
        let data = self.data_dir.clone();
        mixdog_rt::testing::tokens()
            .interactive_io
            .submit(&CancellationToken::new(), move |lane| mixdog_store::checkpoint_purges::list_pending(lane, &data))
            .expect("lane")
            .await
            .expect("job ran")
            .expect("list_pending")
    }

    async fn shutdown(self) {
        self.directory.shutdown().await;
        self.archive.close_mirror().await;
        self.archive.close_projection().await;
        self.index.close();
        self.state.close();
    }
}

fn write_config(path: &std::path::Path, value: Value) {
    std::fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
}

const LOG_ID_BASE: &str = "4f1c2a9e0b7d3c5a6e8f9012";
const LOG_ID_CHILD: &str = "5e2d3b0f1c8e4d6b7f9a0123";

fn commit_record(value: Value) -> CommitRecord {
    let record: Record = serde_json::from_value(value).expect("valid record");
    let encoded = EncodedRecord(mixdog_store::encode::encode_record(record.clone()).expect("encodes"));
    CommitRecord { record: Arc::new(record), encoded }
}

async fn await_hold_arrival(id: &str, arrived_rx: tokio::sync::oneshot::Receiver<()>, delete_task: &mut tokio::task::JoinHandle<Option<Report>>) {
    let timeout = mixdog_rt::time::sleep(std::time::Duration::from_secs(15));
    tokio::pin!(timeout);
    tokio::select! {
        res = arrived_rx => res.expect("delete reached judged_hold"),
        res = &mut *delete_task => {
            lock(&JUDGED_HOLDS).retain(|(entry, _, _)| entry != id);
            panic!("delete task for {id} finished before reaching judged_hold: {res:?}");
        }
        () = &mut timeout => {
            lock(&JUDGED_HOLDS).retain(|(entry, _, _)| entry != id);
            panic!("timed out waiting for {id} to reach judged_hold");
        }
    }
}

fn default_config_doc(delete_days: i64, checkpoints: bool) -> Value {
    json!({
        "desktop": {
            "sessionAutoArchiveDays": 7,
            "sessionAutoDeleteDays": delete_days,
            "sessionAutoDeleteCheckpoints": checkpoints,
            "retentionState": { "enabledAt": (NOW as i64) - 200 * DAY_MS_I64, "restored": {} }
        }
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_retention_delete_purges_checkpoints_only_when_enabled_and_not_retroactively() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let config_path = tmp.path().join("mixdog-config.json");
    write_config(&config_path, default_config_doc(30, true));

    let review = Arc::new(SpyReview::default());
    let held = Arc::new(Mutex::new(HashSet::new()));
    let world = RealWorld::open(data_dir.clone(), config_path.clone(), review.clone(), held).await;

    world.create_archived("sess_auto_on", 60.0, false).await;
    let report = world.run_pass().await.expect("report");
    assert_eq!(report.deleted, ["sess_auto_on"]);
    assert!(!data_dir.join("sessions/sess_auto_on").exists());
    assert_eq!(review.take_purged(), ["sess_auto_on"]);
    assert!(world.pending_markers().await.is_empty(), "marker acknowledged after Ok(())");

    // Second pass must not redeliver.
    world.run_pass().await.expect("second pass");
    assert!(review.purged().is_empty());

    // Disable checkpoint auto-deletion: session is auto-deleted and physically purged, but checkpoints are NOT purged.
    world
        .config
        .write(mixdog_protocol::config::keys::DESKTOP_SESSION_AUTO_DELETE_CHECKPOINTS, json!(false), ConfigWriteMode::Replace)
        .await
        .expect("disable flag");
    world.create_archived("sess_auto_off", 60.0, false).await;
    let report = world.run_pass().await.expect("off pass");
    assert_eq!(report.deleted, ["sess_auto_off"]);
    assert!(!data_dir.join("sessions/sess_auto_off").exists());
    assert!(review.purged().is_empty());
    assert!(world.pending_markers().await.is_empty());

    // Re-enabling the setting later must never retroactively purge checkpoints for `sess_auto_off`.
    world
        .config
        .write(mixdog_protocol::config::keys::DESKTOP_SESSION_AUTO_DELETE_CHECKPOINTS, json!(true), ConfigWriteMode::Replace)
        .await
        .expect("re-enable flag");
    world.run_pass().await.expect("after re-enable");
    assert!(review.purged().is_empty(), "absence never authorizes checkpoint cleanup");

    world.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn non_auto_retention_deletes_archives_and_refusals_never_authorize_checkpoint_purge() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let config_path = tmp.path().join("mixdog-config.json");
    write_config(&config_path, default_config_doc(30, true));

    let review = Arc::new(SpyReview::default());
    let held = Arc::new(Mutex::new(HashSet::new()));
    let world = RealWorld::open(data_dir.clone(), config_path, review.clone(), held.clone()).await;

    // 1. Auto-archive alone must never authorize checkpoint cleanup.
    world.create_idle_unarchived("sess_archived_only", 20.0).await;

    // 2. Manual `thread/delete` via directory and via handle.
    world.create_archived("sess_manual_dir", 60.0, false).await;
    let reply =
        world.directory.request(request("thread/delete", json!({ "threadId": "sess_manual_dir", "opId": "op-m1" }), "op-m1")).await.expect("manual dir delete");
    assert_eq!(reply_value(reply), Value::Bool(true));
    assert!(!data_dir.join("sessions/sess_manual_dir").exists());

    world.create_archived("sess_manual_handle", 60.0, false).await;
    let manual_handle = world.directory.open(&ThreadId::from("sess_manual_handle"), &CallContext::internal("test")).await.expect("open");
    let reply = manual_handle
        .request(request("thread/delete", json!({ "threadId": "sess_manual_handle", "opId": "op-m2" }), "op-m2"))
        .await
        .expect("manual handle delete");
    assert_eq!(reply_value(reply), Value::Bool(true));
    assert!(!data_dir.join("sessions/sess_manual_handle").exists());

    // 3. Ordinary `thread/delete` with `ifIdle` (even spoofing `CallContext::internal("session-auto-retention")`) via directory & handle.
    world.create_archived("sess_ifidle_dir", 60.0, false).await;
    let meta = world.directory.session_meta(&ThreadId::from("sess_ifidle_dir")).await.unwrap().unwrap();
    let forged = CoreRequest {
        method: Method("thread/delete"),
        params: json!({ "threadId": "sess_ifidle_dir", "opId": "op-i1", "ifIdle": { "lastUsedAt": meta.last_used_at } }),
        op: Some(OpId::from("op-i1")),
        ctx: CallContext::internal(CALLER),
    };
    let reply = world.directory.request(forged).await.expect("ordinary ifIdle dir");
    assert_eq!(reply_value(reply), json!({ "deleted": true }));
    assert!(!data_dir.join("sessions/sess_ifidle_dir").exists());

    world.create_archived("sess_ifidle_handle", 60.0, false).await;
    let meta = world.directory.session_meta(&ThreadId::from("sess_ifidle_handle")).await.unwrap().unwrap();
    let idle_handle = world.directory.open(&ThreadId::from("sess_ifidle_handle"), &CallContext::internal("test")).await.expect("open");
    let reply = idle_handle
        .request(request("thread/delete", json!({ "threadId": "sess_ifidle_handle", "opId": "op-i2", "ifIdle": { "lastUsedAt": meta.last_used_at } }), "op-i2"))
        .await
        .expect("ordinary ifIdle handle");
    assert_eq!(reply_value(reply), json!({ "deleted": true }));
    assert!(!data_dir.join("sessions/sess_ifidle_handle").exists());

    // 4. Sub-agent retention delete (`delete_stored_judged`).
    world.create_archived("sess_subagent", 60.0, false).await;
    let sub_header = world.directory.stored_header(&ThreadId::from("sess_subagent")).await.expect("header");
    let sub_activity = crate::session::sub_agent_retention::activity_at(&sub_header);
    let judged = world.archive.snapshot().entry("sess_subagent");
    assert!(world.directory.delete_stored_judged("sess_subagent", sub_activity, &[], &CancellationToken::new(), judged).await.expect("subagent delete"));
    assert!(!data_dir.join("sessions/sess_subagent").exists());

    // 5. Refused / kept auto-retention candidates (favorite, worktree work).
    world.create_archived("sess_favorite", 60.0, true).await;
    world.create_archived("sess_worktree", 60.0, false).await;
    lock(&held).insert("sess_worktree".to_owned());

    // 5b. Manual delete of a session whose header carried legacy `autoDeleteCheckpoints: true` (or even
    // matching `log_id` without `deleted: true`) must never inherit checkpoint-purge authorization.
    for (id, auth_val, op) in [("sess_legacy_bool", json!(true), "op-leg-1"), ("sess_legacy_logid", Value::Null, "op-leg-2")] {
        let mut header = serde_json::Map::new();
        header.insert("title".into(), json!(id));
        header.insert("createdAt".into(), json!(days_ago(90.0) as i64));
        header.insert("lastUsedAt".into(), json!(days_ago(60.0) as i64));
        header.insert("updatedAt".into(), json!(days_ago(60.0) as i64));
        header.insert("autoDeleteCheckpoints".into(), json!(true));
        let tid = ThreadId::from(id);
        world.directory.create_with_id(tid.clone(), header, json!({})).await.expect("create legacy");
        let handle = world.directory.handle(&tid).expect("handle");
        let value = if auth_val.is_null() { json!(handle.log_id.as_ref()) } else { auth_val };
        let patch = CoreRequest {
            method: Method("thread/header/patch"),
            params: json!({ "threadId": id, "set": { "autoDeleteCheckpoints": value }, "unset": [] }),
            op: None,
            ctx: CallContext::internal("test"),
        };
        handle.request(patch).await.expect("patch legacy");
        drop(handle);
        let reply = world.directory.request(request("thread/delete", json!({ "threadId": id, "opId": op }), op)).await.expect("manual delete legacy");
        assert_eq!(reply_value(reply), Value::Bool(true));
        assert!(!data_dir.join("sessions").join(id).exists());
    }

    // 6. Corrupt / mismatched marker files for non-existent sessions must never authorize cleanup.
    let markers = data_dir.join(mixdog_store::checkpoint_purges::CHECKPOINT_PURGES_DIR);
    std::fs::create_dir_all(&markers).unwrap();
    std::fs::write(markers.join("sess_corrupt"), b"garbage").unwrap();
    std::fs::write(markers.join(mixdog_store::checkpoint_purges::marker_file_name("sess_corrupt")), b"garbage").unwrap();
    std::fs::write(markers.join(mixdog_store::checkpoint_purges::marker_file_name("sess_wrong_id")), b"mixdog-checkpoint-purge:v1:sess_other\n").unwrap();

    let report = world.run_pass().await.expect("pass");
    assert_eq!(report.archived, ["sess_archived_only"]);
    assert_eq!(report.kept_for_worktree, ["sess_worktree"]);
    assert!(report.deleted.is_empty());
    assert!(review.purged().is_empty(), "none of the non-auto-retention paths may purge checkpoints");
    assert!(world.pending_markers().await.is_empty());

    world.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_deleted_base_waits_for_fork_and_delivers_after_manual_fork_delete_and_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let config_path = tmp.path().join("mixdog-config.json");
    write_config(&config_path, default_config_doc(30, true));

    let review = Arc::new(SpyReview::default());
    let held = Arc::new(Mutex::new(HashSet::new()));

    // Create a base and a genuine physical-lineage fork (`base: Some(...)`) so `fork_edges` protects base's log.
    let (base_id, fork_id) = {
        let world = RealWorld::open(data_dir.clone(), config_path.clone(), review.clone(), held.clone()).await;
        let base_id = ThreadId::from("sess_fork_base");
        let fork_id = ThreadId::from("sess_fork_child");
        let old_ts = days_ago(90.0) as i64;
        let old_archive = days_ago(60.0);
        let base_header = json!({
            "id": base_id.as_str(),
            "title": base_id.as_str(),
            "createdAt": days_ago(120.0) as i64,
            "lastUsedAt": old_ts,
            "updatedAt": old_ts,
            "archivedAt": old_archive as i64,
        });
        let base_item = commit_record(json!({
            "k": "item",
            "iid": "i-base-1",
            "role": "user",
            "form": "message",
            "model": true,
            "visible": true,
            "refs": [],
            "body": { "inline": { "content": "hello base", "role": "user" } }
        }));
        world.create_logged_session(base_id.as_str(), LOG_ID_BASE, None, base_header.clone(), vec![base_item]).await;
        let base_map = base_header.as_object().expect("base header").clone();
        let _ = world.directory.mark_archived(base_id.as_str(), &base_map, Mark::Archive(Box::new(move || old_archive))).await.expect("archive base");
        let fork_header = json!({
            "id": fork_id.as_str(),
            "title": fork_id.as_str(),
            "createdAt": NOW as i64,
            "lastUsedAt": NOW as i64,
            "updatedAt": NOW as i64,
        });
        let fork_base = json!({ "session": base_id.as_str(), "log_id": LOG_ID_BASE, "end_ordinal_exclusive": 2 });
        world.create_logged_session(fork_id.as_str(), LOG_ID_CHILD, Some(fork_base), fork_header, Vec::new()).await;

        let report = world.run_pass().await.expect("auto-delete base");
        assert_eq!(report.deleted, [base_id.as_str()]);
        assert!(data_dir.join("sessions").join(base_id.as_str()).exists(), "base stays on disk while fork survives");
        assert!(review.purged().is_empty(), "base checkpoints must not purge while fork survives");
        assert!(world.pending_markers().await.is_empty());

        world.shutdown().await;
        (base_id, fork_id)
    };

    // Restart while fork still lives: base remains protected; then manually delete fork.
    {
        let world = RealWorld::open(data_dir.clone(), config_path.clone(), review.clone(), held.clone()).await;
        world.run_pass().await.expect("pass while fork lives");
        assert!(data_dir.join("sessions").join(base_id.as_str()).exists());
        assert!(review.purged().is_empty());

        let reply = world
            .directory
            .request(request("thread/delete", json!({ "threadId": fork_id.as_str(), "opId": "op-del-fork" }), "op-del-fork"))
            .await
            .expect("manual delete fork");
        assert_eq!(reply_value(reply), Value::Bool(true));
        assert!(!data_dir.join("sessions").join(fork_id.as_str()).exists());
        assert!(!data_dir.join("sessions").join(base_id.as_str()).exists(), "base physically purged once fork is gone");
        assert_eq!(world.pending_markers().await, [base_id.as_str()], "only auto-deleted base gets handoff marker");

        // Shutdown BEFORE retention pass runs to prove marker survives restart after physical purge.
        world.shutdown().await;
    }

    // Restart after physical purge: next retention pass delivers ONLY base_id (never fork_id).
    {
        let world = RealWorld::open(data_dir.clone(), config_path, review.clone(), held).await;
        world.run_pass().await.expect("post-restart drain");
        assert_eq!(review.take_purged(), [base_id.as_str()]);
        assert!(world.pending_markers().await.is_empty());
        world.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_delivery_pauses_on_disabled_policy_or_flag_and_retries_busy_errors_across_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let config_path = tmp.path().join("mixdog-config.json");
    write_config(&config_path, default_config_doc(30, true));

    let review = Arc::new(SpyReview::default());
    let held = Arc::new(Mutex::new(HashSet::new()));
    review.fail("sess_busy");

    // First run: sess_ok succeeds, sess_busy fails with ReviewError and retains its marker.
    {
        let world = RealWorld::open(data_dir.clone(), config_path.clone(), review.clone(), held.clone()).await;
        world.create_archived("sess_busy", 70.0, false).await;
        world.create_archived("sess_ok", 60.0, false).await;

        let report = world.run_pass().await.expect("first pass");
        assert_eq!(report.deleted, ["sess_busy", "sess_ok"]);
        assert_eq!(review.take_purged(), ["sess_ok"]);
        assert_eq!(world.pending_markers().await, ["sess_busy"]);
        assert!(lock(&world.logs).iter().any(|line| line.contains("purge checkpoints sess_busy")));
        world.shutdown().await;
    }

    // Clear the busy failure so any unintended delivery while paused would be caught.
    review.clear_fail("sess_busy");

    // Case 1: delete_days == 0 (archive still active) pauses delivery and retains marker.
    {
        write_config(&config_path, default_config_doc(0, true));
        let world = RealWorld::open(data_dir.clone(), config_path.clone(), review.clone(), held.clone()).await;
        let _ = world.run_pass().await;
        assert!(review.purged().is_empty(), "delete_days == 0 must pause checkpoint delivery");
        assert_eq!(world.pending_markers().await, ["sess_busy"]);

        // Case 2: archive_days == 0 and delete_days == 0 pauses delivery and retains marker.
        world.config.write("desktop.sessionAutoArchiveDays", json!(0), ConfigWriteMode::Replace).await.unwrap();
        assert_eq!(world.run_pass().await, None);
        assert!(review.purged().is_empty());
        assert_eq!(world.pending_markers().await, ["sess_busy"]);

        // Case 3: delete_days > 0 with sessionAutoDeleteCheckpoints == false pauses delivery and retains marker.
        world.config.write("desktop.sessionAutoDeleteDays", json!(30), ConfigWriteMode::Replace).await.unwrap();
        world.config.write(mixdog_protocol::config::keys::DESKTOP_SESSION_AUTO_DELETE_CHECKPOINTS, json!(false), ConfigWriteMode::Replace).await.unwrap();
        let _ = world.run_pass().await;
        assert!(review.purged().is_empty(), "flag off must pause checkpoint delivery");
        assert_eq!(world.pending_markers().await, ["sess_busy"]);
        world.shutdown().await;
    }

    // Case 4: invalid delete policy pauses delivery and retains marker.
    {
        write_config(
            &config_path,
            json!({
                "desktop": {
                    "sessionAutoArchiveDays": 7,
                    "sessionAutoDeleteDays": "invalid",
                    "sessionAutoDeleteCheckpoints": true,
                    "retentionState": { "enabledAt": (NOW as i64) - 200 * DAY_MS_I64, "restored": {} }
                }
            }),
        );
        let world = RealWorld::open(data_dir.clone(), config_path.clone(), review.clone(), held.clone()).await;
        assert_eq!(world.run_pass().await, None);
        assert!(review.purged().is_empty(), "invalid retention policy must pause checkpoint delivery");
        assert_eq!(world.pending_markers().await, ["sess_busy"]);
        world.shutdown().await;
    }

    // Case 5: restore valid policy + flag on -> retries and delivers sess_busy once, then clears marker.
    {
        write_config(&config_path, default_config_doc(30, true));
        let world = RealWorld::open(data_dir.clone(), config_path, review.clone(), held).await;
        world.run_pass().await.expect("retry pass");
        assert_eq!(review.take_purged(), ["sess_busy"]);
        assert!(world.pending_markers().await.is_empty());

        world.run_pass().await.expect("quiet pass");
        assert!(review.purged().is_empty());
        world.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boot_purge_delivers_checkpoint_purge_and_unpurged_marker_never_delivers_prematurely() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let config_path = tmp.path().join("mixdog-config.json");
    write_config(&config_path, default_config_doc(30, true));

    let review = Arc::new(SpyReview::default());
    let held = Arc::new(Mutex::new(HashSet::new()));

    // Stage a valid marker for a live session and for an orphan dir-only session: neither is physically purged,
    // so drain must refuse to deliver either.
    {
        let world = RealWorld::open(data_dir.clone(), config_path.clone(), review.clone(), held.clone()).await;
        world.create_idle_unarchived("sess_still_live", 1.0).await;
        std::fs::create_dir_all(data_dir.join("sessions/sess_dir_only")).unwrap();
        let d1 = data_dir.clone();
        let d2 = data_dir.clone();
        mixdog_rt::testing::tokens()
            .durability_io
            .submit(&CancellationToken::new(), move |lane| {
                mixdog_store::checkpoint_purges::record(lane, &d1, "sess_still_live").unwrap();
                mixdog_store::checkpoint_purges::record(lane, &d2, "sess_dir_only").unwrap();
            })
            .expect("lane")
            .await
            .unwrap();

        world.run_pass().await.expect("pass with unpurged markers");
        assert!(review.purged().is_empty(), "unpurged session must never deliver checkpoints");
        assert_eq!(world.pending_markers().await, ["sess_dir_only", "sess_still_live"]);

        // Clean up synthetic markers before testing real boot purge.
        let d3 = data_dir.clone();
        mixdog_rt::testing::tokens()
            .durability_io
            .submit(&CancellationToken::new(), move |lane| {
                mixdog_store::checkpoint_purges::acknowledge(lane, &d3, "sess_still_live").unwrap();
                mixdog_store::checkpoint_purges::acknowledge(lane, &d3, "sess_dir_only").unwrap();
            })
            .expect("lane")
            .await
            .unwrap();
        std::fs::remove_dir_all(data_dir.join("sessions/sess_dir_only")).unwrap();

        // Simulate a crash right after the authorized delete mark landed (before purge_deleted ran) for both
        // `sess_boot_auto` (succeeds on boot) and `sess_boot_blocked` (marker path blocked during boot).
        for id in ["sess_boot_auto", "sess_boot_blocked"] {
            world.create_archived(id, 60.0, false).await;
            let tid = ThreadId::from(id);
            let handle = world.directory.open(&tid, &CallContext::internal("test")).await.expect("open");
            let log_id = world.directory.handle(&tid).expect("session handle").log_id.clone();
            let mark = CoreRequest {
                method: Method("thread/header/patch"),
                params: json!({
                    "threadId": id,
                    "set": { "deleted": true, "autoDeleteCheckpoints": log_id.as_ref() },
                    "unset": []
                }),
                op: None,
                ctx: CallContext::internal("test"),
            };
            handle.request(mark).await.expect("mark");
            drop(handle);
            world.threads.projected().await;
            world.directory.release(&tid).await;
            world.directory.unload_settled(&tid).await;
            assert!(data_dir.join("sessions").join(id).exists(), "{id} not purged yet before crash");
        }

        // Also stage an incomplete base with a pre-existing marker while its fork still references it:
        // drain must keep blocking delivery while `fork_edges` still holds the base.
        let base_header = json!({
            "id": "sess_dangling_base",
            "title": "sess_dangling_base",
            "createdAt": NOW as i64,
            "lastUsedAt": NOW as i64,
            "updatedAt": NOW as i64,
        });
        let fork_header = json!({
            "id": "sess_dangling_child",
            "title": "sess_dangling_child",
            "createdAt": NOW as i64,
            "lastUsedAt": NOW as i64,
            "updatedAt": NOW as i64,
        });
        let base_item = commit_record(json!({
            "k": "item",
            "iid": "i-dang-1",
            "role": "user",
            "form": "message",
            "model": true,
            "visible": true,
            "refs": [],
            "body": { "inline": { "content": "dangling", "role": "user" } }
        }));
        world.create_logged_session("sess_dangling_base", LOG_ID_BASE, None, base_header, vec![base_item]).await;
        world
            .create_logged_session(
                "sess_dangling_child",
                LOG_ID_CHILD,
                Some(json!({ "session": "sess_dangling_base", "log_id": LOG_ID_BASE, "end_ordinal_exclusive": 2 })),
                fork_header,
                Vec::new(),
            )
            .await;
        let d_dang = data_dir.clone();
        mixdog_rt::testing::tokens()
            .durability_io
            .submit(&CancellationToken::new(), move |lane| mixdog_store::checkpoint_purges::record(lane, &d_dang, "sess_dangling_base").unwrap())
            .expect("lane")
            .await
            .unwrap();
        world.shutdown().await;
    }

    std::fs::remove_file(data_dir.join("sessions/sess_dangling_base/log.000000")).unwrap();
    let blocker =
        data_dir.join(mixdog_store::checkpoint_purges::CHECKPOINT_PURGES_DIR).join(mixdog_store::checkpoint_purges::marker_file_name("sess_boot_blocked"));
    std::fs::create_dir_all(&blocker).unwrap();

    // Reopen: boot_purge purges sess_boot_auto (emitting marker), skips sess_boot_blocked without bricking boot,
    // and drops incomplete sess_dangling_base while keeping its fork edge.
    {
        let world = RealWorld::open(data_dir.clone(), config_path, review.clone(), held).await;
        assert!(!data_dir.join("sessions/sess_boot_auto").exists(), "boot_purge removed sess_boot_auto");
        assert!(data_dir.join("sessions/sess_boot_blocked").exists(), "blocked session stays intact with approval");
        assert!(!data_dir.join("sessions/sess_dangling_base").exists(), "incomplete dir dropped");
        assert_eq!(world.pending_markers().await, ["sess_boot_auto", "sess_dangling_base"]);

        world.run_pass().await.expect("first pass after boot_purge");
        assert_eq!(review.take_purged(), ["sess_boot_auto"], "dangling fork edge must block sess_dangling_base");
        assert_eq!(world.pending_markers().await, ["sess_dangling_base"]);

        // Clearing the marker blocker lets the next retention pass purge and deliver sess_boot_blocked.
        std::fs::remove_dir(&blocker).unwrap();
        world.run_pass().await.expect("retry after unblocking marker path");
        assert!(!data_dir.join("sessions/sess_boot_blocked").exists());
        assert_eq!(review.take_purged(), ["sess_boot_blocked"]);
        assert_eq!(world.pending_markers().await, ["sess_dangling_base"]);

        // Once the dangling fork is deleted and purged, sess_dangling_base finally delivers.
        world.index.mark_deleted("sess_dangling_child").await.unwrap();
        world.threads.purge_deleted().await.unwrap();
        world.run_pass().await.expect("drain after dangling fork removed");
        assert_eq!(review.take_purged(), ["sess_dangling_base"]);
        assert!(world.pending_markers().await.is_empty());
        world.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn in_flight_policy_change_or_cancel_blocks_checkpoint_authorization_and_preserves_policy_identity() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let config_path = tmp.path().join("mixdog-config.json");
    write_config(&config_path, default_config_doc(30, true));

    let review = Arc::new(SpyReview::default());
    let held = Arc::new(Mutex::new(HashSet::new()));
    let world = RealWorld::open(data_dir.clone(), config_path, review.clone(), held).await;

    // Toggling sessionAutoDeleteCheckpoints preserves PolicyIdentity; changing delete_days advances it.
    let before = world.host.identity().current();
    world.config.write(mixdog_protocol::config::keys::DESKTOP_SESSION_AUTO_DELETE_CHECKPOINTS, json!(false), ConfigWriteMode::Replace).await.unwrap();
    assert_eq!(world.host.identity().current(), before, "checkpoint flag must not perturb archive PolicyIdentity");
    world.config.write(mixdog_protocol::config::keys::DESKTOP_SESSION_AUTO_DELETE_CHECKPOINTS, json!(true), ConfigWriteMode::Replace).await.unwrap();
    assert_eq!(world.host.identity().current(), before);
    world.config.write("desktop.sessionAutoDeleteDays", json!(0), ConfigWriteMode::Replace).await.unwrap();
    assert_ne!(world.host.identity().current(), before, "delete_days change still moves PolicyIdentity");
    world.config.write("desktop.sessionAutoDeleteDays", json!(30), ConfigWriteMode::Replace).await.unwrap();

    // Pause an in-flight auto-delete right after archive judgment and disable the flag before mark admission.
    world.create_archived("sess_hold_flag_off", 60.0, false).await;
    let (arrived_tx, arrived_rx) = tokio::sync::oneshot::channel();
    let (go_tx, go_rx) = tokio::sync::oneshot::channel();
    lock(&JUDGED_HOLDS).push(("sess_hold_flag_off".to_owned(), arrived_tx, go_rx));
    let host_task = world.host.clone();
    let mut delete_task = tokio::spawn(async move {
        let clock = || NOW;
        run_pass(host_task.as_ref(), &clock, &CancellationToken::new(), &Arc::default(), Control { idle: None, pending: &mut HashSet::new() }).await.unwrap()
    });
    await_hold_arrival("sess_hold_flag_off", arrived_rx, &mut delete_task).await;
    world.config.write(mixdog_protocol::config::keys::DESKTOP_SESSION_AUTO_DELETE_CHECKPOINTS, json!(false), ConfigWriteMode::Replace).await.unwrap();
    let _ = go_tx.send(());
    let report = delete_task.await.unwrap().expect("report");
    assert_eq!(report.deleted, ["sess_hold_flag_off"]);
    assert!(review.purged().is_empty(), "flag turned off mid-delete must not authorize checkpoint cleanup");
    assert!(world.pending_markers().await.is_empty());

    // Pause another in-flight auto-delete and bounce delete_days 30 -> 0 -> 30 (moving PolicyIdentity): must not authorize.
    world.config.write(mixdog_protocol::config::keys::DESKTOP_SESSION_AUTO_DELETE_CHECKPOINTS, json!(true), ConfigWriteMode::Replace).await.unwrap();
    world.create_archived("sess_hold_identity_moved", 60.0, false).await;
    let (arrived_tx, arrived_rx) = tokio::sync::oneshot::channel();
    let (go_tx, go_rx) = tokio::sync::oneshot::channel();
    lock(&JUDGED_HOLDS).push(("sess_hold_identity_moved".to_owned(), arrived_tx, go_rx));
    let host_task = world.host.clone();
    let mut delete_task = tokio::spawn(async move {
        let clock = || NOW;
        run_pass(host_task.as_ref(), &clock, &CancellationToken::new(), &Arc::default(), Control { idle: None, pending: &mut HashSet::new() }).await.unwrap()
    });
    await_hold_arrival("sess_hold_identity_moved", arrived_rx, &mut delete_task).await;
    world.config.write("desktop.sessionAutoDeleteDays", json!(0), ConfigWriteMode::Replace).await.unwrap();
    world.config.write("desktop.sessionAutoDeleteDays", json!(30), ConfigWriteMode::Replace).await.unwrap();
    let _ = go_tx.send(());
    let report = delete_task.await.unwrap().expect("report");
    assert_eq!(report.deleted, ["sess_hold_identity_moved"]);
    assert!(review.purged().is_empty(), "policy identity move mid-delete must not authorize checkpoint cleanup");
    assert!(world.pending_markers().await.is_empty());

    // Cancelled pass does not drain pending markers and retains them on disk.
    let d = data_dir.clone();
    mixdog_rt::testing::tokens()
        .durability_io
        .submit(&CancellationToken::new(), move |lane| mixdog_store::checkpoint_purges::record(lane, &d, "sess_cancel_kept").unwrap())
        .expect("lane")
        .await
        .unwrap();
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert_eq!(world.run_pass_with(&cancelled).await, None);
    assert!(review.purged().is_empty());
    assert_eq!(world.pending_markers().await, ["sess_cancel_kept"]);

    // Uncancelled pass drains it cleanly.
    world.run_pass().await.expect("drain");
    assert_eq!(review.take_purged(), ["sess_cancel_kept"]);
    assert!(world.pending_markers().await.is_empty());

    world.shutdown().await;
}
