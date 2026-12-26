use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::message::AgentMessage;
use mixdog_agent::offload::ArtifactStore;
use mixdog_core_api::CoreError;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::ids::{ItemId, ThreadId};
use mixdog_core_run::run_host::artifact::ToolResultArtifacts;
use mixdog_core_session::session::run::Compaction;
use mixdog_core_session::session::testing::offload_replay::{item, within};
use mixdog_core_session::session::testing::{Rig, TestCompaction};
use mixdog_core_session::session::turn_ops::{Books, CompactionCommit, ManualCompaction, OffloadCopies};
use mixdog_core_session::session::{SessionDirectory, SystemClock};
use mixdog_store::schema::record::{Header, Record};
use serde_json::{Value, json};

fn io() -> mixdog_core_api::domain::tool::ToolIo {
    let tokens = mixdog_rt::testing::tokens();
    mixdog_core_api::domain::tool::ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io }
}

/// The rig's compaction engine, with the host's own prune over `data`.
struct Pruning {
    rig: Arc<TestCompaction>,
    data: std::path::PathBuf,
    /// How many listings the host's prune has made (the open's reconcile is the first).
    listings: tokio::sync::watch::Sender<usize>,
    /// How many prunes of listed sidecars have ended.
    prunes: tokio::sync::watch::Sender<usize>,
    /// What happens to the session once the next prune has read it, before it deletes; an open then prunes nothing itself.
    meanwhile: std::sync::Mutex<Option<futures::future::BoxFuture<'static, ()>>>,
    closed_only: bool,
}

/// An hour old: past the ten minutes a sidecar is kept whatever names it.
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup ages a fixture file")]
fn age(path: &str) {
    let file = std::fs::File::options().write(true).open(path).expect("the sidecar");
    file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3_600)).expect("aged");
}

async fn persist(store: &ToolResultArtifacts, text: &str) -> String {
    store.persist(text).await.expect("persisted").path
}

#[allow(clippy::disallowed_methods, reason = "test reads the data dir")]
fn exists(path: &str) -> bool {
    Path::new(path).exists()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_committed_compaction_prunes_the_sidecars_nothing_the_session_holds_reaches() {
    let data = tempfile::tempdir().expect("data dir");
    let id = ThreadId::from("sess_prune");
    let store = ToolResultArtifacts::new(io(), data.path(), id.as_str());
    let other = ToolResultArtifacts::new(io(), data.path(), "sess_other");

    let rig = Rig::new();
    let mut deps = rig.deps_parts(rig.store.clone());
    let (listings, mut listed) = tokio::sync::watch::channel(0);
    let prunes = tokio::sync::watch::channel(0).0;
    deps.compaction =
        Arc::new(Pruning { rig: rig.compaction.clone(), data: data.path().to_path_buf(), listings, prunes, meanwhile: Default::default(), closed_only: false });
    let creator = SessionDirectory::new(rig.deps());
    creator.create_with_id(id.clone(), json!({ "cwd": "/ws" }).as_object().cloned().expect("object"), json!({})).await.expect("create");
    // The queued message names its sidecar by file name (the content's SHA-256), before the sidecar is written.
    let queued_name = format!("{:x}.txt", <sha2::Sha256 as sha2::Digest>::digest("a queued message names this".as_bytes()));
    let entry: Record = serde_json::from_value(json!({
        "k": "queue", "qid": "q1", "action": "enqueue",
        "entry": { "inline": { "message": format!("look at {queued_name}"), "enqueuedAt": 1, "priority": "next" } },
    }))
    .expect("queue record");
    rig.store.seed(&id, vec![entry]);
    let directory = SessionDirectory::new(Arc::new(deps));
    directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    // The open reconciles the session's sidecars with what it stores; the sidecars are written once it has listed.
    within("the open lists", listed.wait_for(|count| *count >= 1)).await.expect("the open lists");

    let reached = persist(&store, "reached through the kept archive").await;
    let kept = persist(&store, &json!({ "path": reached }).to_string()).await;
    let dropped = persist(&store, "a result the compaction dropped").await;
    let stray = persist(&store, "nothing names this").await;
    let queued = persist(&store, "a queued message names this").await;
    assert!(queued.ends_with(&queued_name), "{queued}");
    let reused = persist(&store, "a turn reuses this").await;
    let foreign = persist(&other, "another session's result").await;
    for path in [&reached, &kept, &dropped, &stray, &queued, &reused, &foreign] {
        age(path);
    }
    let young = persist(&store, "written a moment ago").await;

    // A turn persists a result whose sidecar is already there: it is the turn's now.
    assert_eq!(persist(&store, "a turn reuses this").await, reused);
    let summary = (ItemId::from("sum1".to_owned()), json!({ "role": "tool", "toolCallId": "c1", "content": format!("[archived: {kept}]") }));
    let compaction = Compaction { replacement: vec![summary], at: 5, dropped_count: 1, dropped: None };
    assert_eq!(directory.commit_compaction(&id, Vec::new(), compaction, None).await.expect("answered"), CompactionCommit::Applied);

    let state = |path: &String| (path.rsplit(['/', '\\']).next().unwrap_or_default().to_owned(), exists(path));
    let got: Vec<(String, bool)> = [&kept, &reached, &queued, &young, &reused, &foreign, &dropped, &stray].into_iter().map(state).collect();
    let want: Vec<(String, bool)> =
        [(&kept, true), (&reached, true), (&queued, true), (&young, true), (&reused, true), (&foreign, true), (&dropped, false), (&stray, false)]
            .into_iter()
            .map(|(path, kept)| (state(path).0, kept))
            .collect();
    assert_eq!(got, want);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_github_raw_output_the_stored_transcript_no_longer_names_goes_at_the_open_and_after_the_compactions_save() {
    let data = tempfile::tempdir().expect("data dir");
    let id = ThreadId::from("sess_github");
    let store = ToolResultArtifacts::new(io(), data.path(), id.as_str());
    let shown = persist(&store, r#"{"data":{"repository":{"pullRequests":{"nodes":[{"number":7}]}}}}"#).await;
    let orphan = persist(&store, r#"{"data":{"repository":{"issues":{"nodes":[{"number":3}]}}}}"#).await;
    for path in [&shown, &orphan] {
        age(path);
    }

    let rig = Rig::new();
    let mut deps = rig.deps_parts(rig.store.clone());
    let listings = tokio::sync::watch::channel(0).0;
    let (prunes, mut pruned) = tokio::sync::watch::channel(0);
    deps.compaction =
        Arc::new(Pruning { rig: rig.compaction.clone(), data: data.path().to_path_buf(), listings, prunes, meanwhile: Default::default(), closed_only: false });
    let creator = SessionDirectory::new(rig.deps());
    creator.create_with_id(id.clone(), json!({ "cwd": "/ws" }).as_object().cloned().expect("object"), json!({})).await.expect("create");
    // What a compaction's save stored before the process stopped: the transcript names one raw output, not the other.
    rig.store.seed(
        &id,
        vec![
            item("u1".to_owned(), &json!({ "role": "user", "content": "list the open pull requests" })),
            item("a1".to_owned(), &json!({ "role": "assistant", "content": format!("[github output offloaded: {shown}]") })),
        ],
    );
    let directory = SessionDirectory::new(Arc::new(deps));
    directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    within("the open's reconcile prunes", pruned.wait_for(|count| *count >= 1)).await.expect("pruned");
    assert_eq!((exists(&shown), exists(&orphan)), (true, false), "the open removes only what the stored transcript no longer names");

    let summary = (ItemId::from("sum1".to_owned()), json!({ "role": "user", "content": "[summary] the pull requests were listed" }));
    let compaction = Compaction { replacement: vec![summary], at: 5, dropped_count: 2, dropped: None };
    // The compaction replaces the whole context it was planned on.
    let snapshot = within("the context is read", directory.model_context(&id).read()).await.expect("context").into_iter().map(|(iid, _)| iid).collect();
    assert_eq!(directory.commit_compaction(&id, snapshot, compaction, None).await.expect("answered"), CompactionCommit::Applied);
    within("the compaction's prune ends", pruned.wait_for(|count| *count >= 2)).await.expect("pruned");
    assert!(!exists(&shown), "the raw output the stored compaction no longer names is removed");
}

/// The results of a session that is not open go by what is stored alone: its own transcript and archives, and those of the
/// sessions that copied from it, also once it is deleted itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stored_tool_results_no_conversation_references_go() {
    let data = tempfile::tempdir().expect("data dir");
    let id = ThreadId::from("sess_stored");
    let store = ToolResultArtifacts::new(io(), data.path(), id.as_str());
    let deleted = ToolResultArtifacts::new(io(), data.path(), "sess_gone");
    let reached = persist(&store, "reached through the kept archive").await;
    let kept = persist(&store, &json!({ "path": reached }).to_string()).await;
    let stray = persist(&store, "nothing names this").await;
    let copied = persist(&deleted, "a copy names this").await;
    let lost = persist(&deleted, "its session is gone").await;
    for path in [&reached, &kept, &stray, &copied, &lost] {
        age(path);
    }
    let rig = Rig::new();
    let mut deps = rig.deps_parts(rig.store.clone());
    let (listings, prunes) = (tokio::sync::watch::channel(0).0, tokio::sync::watch::channel(0).0);
    deps.compaction =
        Arc::new(Pruning { rig: rig.compaction.clone(), data: data.path().to_path_buf(), listings, prunes, meanwhile: Default::default(), closed_only: false });
    let creator = SessionDirectory::new(rig.deps());
    for (session, fields, named) in
        [(&id, json!({ "cwd": "/ws" }), &kept), (&ThreadId::from("sess_copy"), json!({ "cwd": "/ws", "offloadSources": ["sess_gone"] }), &copied)]
    {
        creator.create_with_id(session.clone(), fields.as_object().cloned().expect("object"), json!({})).await.expect("create");
        rig.store.seed(session, vec![item("a1".to_owned(), &json!({ "role": "assistant", "content": format!("[archived: {named}]") }))]);
    }
    let directory = SessionDirectory::new(Arc::new(deps));
    let cancel = tokio_util::sync::CancellationToken::new();
    let paths = |paths: &[&String]| paths.iter().map(std::path::PathBuf::from).collect::<Vec<_>>();
    assert!(directory.prune_stored_tool_results(&id, true, paths(&[&reached, &kept, &stray]), Arc::new(|| true), &cancel).await);
    assert!(directory.prune_stored_tool_results(&ThreadId::from("sess_gone"), false, paths(&[&copied, &lost]), Arc::new(|| true), &cancel).await);
    assert_eq!([&reached, &kept, &stray, &copied, &lost].map(|path| exists(path)), [true, true, false, true, false]);

    // Work in the background uses the session's files after its turn; an open session's own prune judges its results.
    assert!(!directory.thread_or_its_work_running(&id).await);
    rig.work.0.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(directory.thread_or_its_work_running(&id).await);
    rig.work.0.store(false, std::sync::atomic::Ordering::SeqCst);
    directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    let unsaved = persist(&store, "named by what is not saved yet").await;
    age(&unsaved);
    assert!(directory.prune_stored_tool_results(&id, true, paths(&[&unsaved]), Arc::new(|| true), &cancel).await);
    assert!(exists(&unsaved));
}

/// What a prune read of a closed session holds only while the session stays closed and unwritten and the data directory ours.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_opened_or_written_while_its_stored_results_are_judged_keeps_them() {
    #[derive(PartialEq)]
    enum Meanwhile {
        Nothing,
        Opened,
        Written,
        Lost,
    }
    for meanwhile in [Meanwhile::Opened, Meanwhile::Written, Meanwhile::Lost, Meanwhile::Nothing] {
        let data = tempfile::tempdir().expect("data dir");
        let id = ThreadId::from("sess_judged");
        let stray = persist(&ToolResultArtifacts::new(io(), data.path(), id.as_str()), "nothing names this").await;
        age(&stray);
        let rig = Rig::new();
        let mut deps = rig.deps_parts(rig.store.clone());
        let (listings, prunes) = (tokio::sync::watch::channel(0).0, tokio::sync::watch::channel(0).0);
        let pruning = Arc::new(Pruning {
            rig: rig.compaction.clone(),
            data: data.path().to_path_buf(),
            listings,
            prunes,
            meanwhile: Default::default(),
            closed_only: true,
        });
        deps.compaction = pruning.clone();
        let creator = SessionDirectory::new(rig.deps());
        creator.create_with_id(id.clone(), json!({ "cwd": "/ws" }).as_object().cloned().expect("object"), json!({})).await.expect("create");
        let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
        let (opener, opened) = (directory.clone(), id.clone());
        let step: Option<futures::future::BoxFuture<'static, ()>> = match meanwhile {
            Meanwhile::Opened => Some(Box::pin(async move {
                opener.open_handle(&opened, &CallContext::internal("test")).await.expect("open");
            })),
            Meanwhile::Written => Some(Box::pin(async move { drop(mixdog_store::log_epoch::writing(opened.as_str())) })),
            Meanwhile::Lost | Meanwhile::Nothing => None,
        };
        *pruning.meanwhile.lock().unwrap() = step;
        let ours = meanwhile != Meanwhile::Lost;
        let cancel = tokio_util::sync::CancellationToken::new();
        assert!(directory.prune_stored_tool_results(&id, true, vec![std::path::PathBuf::from(&stray)], Arc::new(move || ours), &cancel).await);
        assert_eq!(exists(&stray), meanwhile != Meanwhile::Nothing);
    }
}

/// A parent had its chance to use a sub-agent's report once a turn of it ended after the report, and none is to come.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_parent_heard_a_report_once_a_later_turn_of_it_ended() {
    let rig = Rig::new();
    let creator = SessionDirectory::new(rig.deps());
    for (id, fields) in [("sess_silent", json!({ "lastUsedAt": 900 })), ("sess_ended", json!({ "newsEndedAt": 100, "quietEndedAt": 50 }))] {
        creator.create_with_id(ThreadId::from(id), fields.as_object().cloned().expect("object"), json!({})).await.expect("create");
    }
    let directory = SessionDirectory::new(rig.deps());
    let (silent, ended) = (ThreadId::from("sess_silent"), ThreadId::from("sess_ended"));
    assert!(!directory.heard_by(&silent, 10.0).await, "no turn of it ended");
    assert!(directory.heard_by(&ended, 99.0).await);
    assert!(!directory.heard_by(&ended, 100.0).await, "its last turn ended before the report");
    assert!(directory.heard_by(&ThreadId::from("sess_never"), 10.0).await, "nobody is left to hear it");
    let queued: Record = serde_json::from_value(json!({
        "k": "queue", "qid": "q1", "action": "enqueue",
        "entry": { "inline": { "message": "the report", "enqueuedAt": 1, "priority": "next" } },
    }))
    .expect("queue record");
    rig.store.seed(&ended, vec![queued]);
    assert!(!directory.heard_by(&ended, 99.0).await, "the report still waits for its turn");
}

#[async_trait]
impl ManualCompaction for Pruning {
    async fn compact(
        &self,
        thread: &ThreadId,
        trigger: &str,
        require_reduction: bool,
        summarize: bool,
        cancel: &mixdog_agent::cancel::Cancel,
    ) -> Result<Option<Value>, CoreError> {
        self.rig.compact(thread, trigger, require_reduction, summarize, cancel).await
    }
    async fn compact_for_heir(
        &self,
        source: &ThreadId,
        rows: &[Value],
        budget_tokens: u64,
        summarize: bool,
        copy_to: Option<(&ThreadId, &str)>,
    ) -> Result<Option<Vec<Value>>, CoreError> {
        self.rig.compact_for_heir(source, rows, budget_tokens, summarize, copy_to).await
    }
    async fn post_compact(&self, thread: &ThreadId, trigger: &str) {
        self.rig.post_compact(thread, trigger).await;
    }
    async fn offload_candidates(&self, thread: &ThreadId) -> Vec<std::path::PathBuf> {
        if self.closed_only {
            return Vec::new();
        }
        let candidates = super::manual_compaction::offload_candidates(&io(), &self.data, &SystemClock, thread).await;
        self.listings.send_modify(|count| *count += 1);
        candidates
    }
    async fn prune_offloads(&self, thread: &ThreadId, candidates: Vec<std::path::PathBuf>, transcripts: String, copies: OffloadCopies) {
        let meanwhile = self.meanwhile.lock().unwrap().take();
        if let Some(meanwhile) = meanwhile {
            meanwhile.await;
        }
        super::manual_compaction::prune_offloads(&io(), &self.data, &SystemClock, thread, candidates, transcripts, copies).await;
        self.prunes.send_modify(|count| *count += 1);
    }
    async fn rearm(&self, thread: &ThreadId) {
        self.rig.rearm(thread).await;
    }
    fn recover_workers(&self, thread: &ThreadId) {
        self.rig.recover_workers(thread);
    }
    fn invalidate_context_status(&self, thread: &ThreadId) {
        self.rig.invalidate_context_status(thread);
    }
    fn books(&self, thread: &ThreadId, header: &Header) -> Option<Books> {
        self.rig.books(thread, header)
    }
    async fn prepare_books(&self, thread: &ThreadId, provider: &str, messages: &[AgentMessage]) {
        self.rig.prepare_books(thread, provider, messages).await;
    }
    fn synced_compaction(&self, header: &Header, install: bool) -> Option<Value> {
        self.rig.synced_compaction(header, install)
    }
    fn route_config(&self, header: &Header) -> mixdog_app_protocol::v2::thread::ThreadRoute {
        self.rig.route_config(header)
    }
    fn settings_changes(&self, thread: &ThreadId) -> Option<mixdog_core_session::session::turn_ops::SettingsFeed> {
        self.rig.settings_changes(thread)
    }
}
