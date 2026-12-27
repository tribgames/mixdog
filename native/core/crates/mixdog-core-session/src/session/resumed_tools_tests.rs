//! `resumeSession`'s `_refreshResumedTools` (`SessionDeps.resumed_tools`): a stored thread opened
//! for use writes its refreshed tool surface asynchronously after open completes; a new thread does not ask.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_api::ThreadHandle;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::ThreadId;
use mixdog_store::schema::record::Header;
use mixdog_store::schema::record::HeaderChange;
use serde_json::json;
use tokio::sync::Notify;

use super::ResumedTools;
use super::SessionDirectory;
use super::seams::RunOutcome;
use super::testing::Rig;
use super::testing::awaiting;
use super::testing::lock;
use super::tests::start_thread;
use super::tests::turn;
use crate::eventually_on;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stored_thread_opened_for_use_takes_its_refreshed_tools() {
    let rig = Rig::new();
    let first = SessionDirectory::new(rig.deps());
    let created = start_thread(&first).await;
    let id = created.id.clone();
    assert!(lock(&rig.resumed.asked).is_empty(), "a new thread builds its own surface");
    first.shutdown().await;

    let refreshed = json!({ "toolSpec": "mcp", "tools": [{ "name": "read" }] });
    *lock(&rig.resumed.change) =
        Some(HeaderChange { set: refreshed.as_object().unwrap().clone(), unset: vec!["toolExposureMode".into()], patch: Default::default() });
    let second = SessionDirectory::new(rig.deps());
    let opened = second.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    eventually_on!(&[&opened.cell.stepped], || (opened.cell.header.load().get("toolSpec") == Some(&json!("mcp"))).then_some(())).await;
    assert_eq!(*lock(&rig.resumed.asked), [id.as_str().to_owned()]);
    assert_eq!(opened.cell.header.load().get("tools"), Some(&json!([{ "name": "read" }])));
    second.shutdown().await;
}

struct GatedResumedTools {
    entered: Arc<Notify>,
    gate: Arc<Notify>,
    calls: Arc<AtomicUsize>,
    dropped: Arc<AtomicBool>,
    drop_log: Option<Arc<Mutex<Vec<String>>>>,
    change: HeaderChange,
}

impl GatedResumedTools {
    fn new(change: HeaderChange) -> Self {
        Self {
            entered: Arc::new(Notify::new()),
            gate: Arc::new(Notify::new()),
            calls: Arc::new(AtomicUsize::new(0)),
            dropped: Arc::new(AtomicBool::new(false)),
            drop_log: None,
            change,
        }
    }
}

struct DropMark {
    dropped: Arc<AtomicBool>,
    log: Option<Arc<Mutex<Vec<String>>>>,
}

impl Drop for DropMark {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
        if let Some(log) = &self.log {
            lock(log).push("refreshed-dropped".to_owned());
        }
    }
}

#[async_trait]
impl ResumedTools for GatedResumedTools {
    async fn refreshed(&self, _id: &ThreadId, _header: &Header) -> Option<HeaderChange> {
        let _mark = DropMark { dropped: self.dropped.clone(), log: self.drop_log.clone() };
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.entered.notify_one();
        self.gate.notified().await;
        Some(self.change.clone())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cold_open_does_not_block_on_slow_resumed_tools_refresh() {
    let rig = Rig::new();
    let first = SessionDirectory::new(rig.deps());
    let created = start_thread(&first).await;
    let id = created.id.clone();
    first.shutdown().await;

    let refreshed = json!({ "toolSpec": "mcp-async" });
    let gated = Arc::new(GatedResumedTools::new(HeaderChange { set: refreshed.as_object().unwrap().clone(), unset: Vec::new(), patch: Default::default() }));
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.resumed_tools = gated.clone();
    let second = SessionDirectory::new(Arc::new(deps));
    let opened = awaiting(|| "cold open must not wait for resumed_tools refresh".to_owned(), second.open_handle(&id, &CallContext::internal("test")))
        .await
        .expect("open");
    assert_ne!(opened.cell.header.load().get("toolSpec"), Some(&json!("mcp-async")));

    gated.gate.notify_one();
    eventually_on!(&[&opened.cell.stepped], || (opened.cell.header.load().get("toolSpec") == Some(&json!("mcp-async"))).then_some(())).await;
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn immediate_turn_start_after_cold_open_waits_for_resumed_tools_refresh() {
    let rig = Rig::new();
    let first = SessionDirectory::new(rig.deps());
    let created = start_thread(&first).await;
    let id = created.id.clone();
    created
        .request(CoreRequest {
            method: Method("thread/header/patch"),
            params: json!({
                "threadId": id.as_str(),
                "set": { "disallowedTools": ["legacy"] },
                "unset": [],
            }),
            op: None,
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("seed header");
    first.shutdown().await;

    let seen_header: Arc<Mutex<Option<Header>>> = Arc::new(Mutex::new(None));
    let run_started = Arc::new(Notify::new());
    let seen_for_run = seen_header.clone();
    let started_for_run = run_started.clone();
    rig.set_script(Arc::new(move |run| {
        let seen = seen_for_run.clone();
        let started = started_for_run.clone();
        Box::pin(async move {
            *lock(&seen) = Some(run.header.clone());
            started.notify_one();
            run.port.input_durable().await.expect("input durable");
            RunOutcome::Completed(Default::default())
        })
    }));

    let refreshed = json!({
        "mcpScopeId": "scope-refreshed",
        "toolSpec": "mcp-refreshed",
        "tools": [{ "name": "read" }],
    });
    let gated = Arc::new(GatedResumedTools::new(HeaderChange {
        set: refreshed.as_object().unwrap().clone(),
        unset: vec!["disallowedTools".into()],
        patch: Default::default(),
    }));
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.resumed_tools = gated.clone();
    let second = SessionDirectory::new(Arc::new(deps));
    let opened = second.open_handle(&id, &CallContext::internal("test")).await.expect("open");

    let handle_for_turn = opened.clone();
    let turn_task = tokio::spawn(async move { turn(&handle_for_turn, "hello", "op-turn-1").await });

    awaiting(|| "refresh entered".to_owned(), gated.entered.notified()).await;
    assert!(
        mixdog_rt::time::timeout(Duration::from_millis(80), run_started.notified()).await.is_err(),
        "turn/start must wait for in-flight resumed_tools refresh before running"
    );

    gated.gate.notify_one();
    awaiting(|| "turn finished".to_owned(), turn_task).await.expect("turn join");
    awaiting(|| "run started".to_owned(), run_started.notified()).await;

    let header = lock(&seen_header).clone().expect("run captured header");
    assert_eq!(header.get("mcpScopeId"), Some(&json!("scope-refreshed")));
    assert_eq!(header.get("toolSpec"), Some(&json!("mcp-refreshed")));
    assert_eq!(header.get("tools"), Some(&json!([{ "name": "read" }])));
    assert_eq!(header.get("disallowedTools"), None);
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_header_route_change_is_not_overwritten_by_stale_resumed_tools_refresh() {
    let rig = Rig::new();
    let first = SessionDirectory::new(rig.deps());
    let created = start_thread(&first).await;
    let id = created.id.clone();
    first.shutdown().await;

    let stale = json!({
        "mcpScopeId": "stale-scope",
        "toolSpec": "stale-open-spec",
        "tools": [{ "name": "stale" }],
    });
    let gated = Arc::new(GatedResumedTools::new(HeaderChange { set: stale.as_object().unwrap().clone(), unset: Vec::new(), patch: Default::default() }));
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.resumed_tools = gated.clone();
    let second = SessionDirectory::new(Arc::new(deps));
    let opened = second.open_handle(&id, &CallContext::internal("test")).await.expect("open");

    awaiting(|| "refresh entered".to_owned(), gated.entered.notified()).await;

    opened
        .request(CoreRequest {
            method: Method("thread/header/patch"),
            params: json!({
                "threadId": id.as_str(),
                "set": {
                    "provider": "anthropic-oauth",
                    "model": "claude-switched",
                    "toolSpec": "switched-route-spec",
                    "tools": [{ "name": "switched" }],
                },
                "unset": [],
            }),
            op: None,
            ctx: CallContext::internal("route-switch"),
        })
        .await
        .expect("concurrent route patch");

    gated.gate.notify_one();
    awaiting(|| "refresh settled".to_owned(), opened.resumed_tools.settled()).await;

    let header = opened.cell.header.load_full();
    assert_eq!(header.get("provider"), Some(&json!("anthropic-oauth")));
    assert_eq!(header.get("model"), Some(&json!("claude-switched")));
    assert_eq!(header.get("toolSpec"), Some(&json!("switched-route-spec")));
    assert_eq!(header.get("tools"), Some(&json!([{ "name": "switched" }])));
    // The concurrent route switch did not touch `mcpScopeId`, so the freshly minted scope is still adopted via narrow CAS.
    assert_eq!(header.get("mcpScopeId"), Some(&json!("stale-scope")));
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resumed_persisted_queue_waits_for_resumed_tools_refresh_before_starting_turn() {
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::bounded::Text;
    use mixdog_store::schema::record::{QueueAction, QueueRecord, Record};

    let rig = Rig::new();
    let first = SessionDirectory::new(rig.deps());
    let created = start_thread(&first).await;
    let id = created.id.clone();
    created
        .request(CoreRequest {
            method: Method("thread/header/patch"),
            params: json!({
                "threadId": id.as_str(),
                "set": { "disallowedTools": ["legacy"] },
                "unset": [],
            }),
            op: None,
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("seed header");
    first.shutdown().await;

    let entry = json!({
        "kind": "prompt",
        "text": "persisted prompt",
        "content": "persisted prompt",
        "enqueuedAt": 1,
        "priority": "next",
    });
    rig.store.append_record(
        &id,
        Record::Queue(QueueRecord {
            qid: Text::try_from("restored-mcp-1").unwrap(),
            action: QueueAction::Enqueue,
            reason: None,
            op: None,
            entry: Some(Slot::Inline(entry)),
        }),
    );

    let seen_header: Arc<Mutex<Option<Header>>> = Arc::new(Mutex::new(None));
    let run_started = Arc::new(Notify::new());
    let seen_for_run = seen_header.clone();
    let started_for_run = run_started.clone();
    rig.set_script(Arc::new(move |run| {
        let seen = seen_for_run.clone();
        let started = started_for_run.clone();
        Box::pin(async move {
            *lock(&seen) = Some(run.header.clone());
            started.notify_one();
            run.port.input_durable().await.expect("input durable");
            RunOutcome::Completed(Default::default())
        })
    }));

    let refreshed = json!({
        "mcpScopeId": "scope-refreshed",
        "toolSpec": "mcp-refreshed",
        "tools": [{ "name": "read" }],
    });
    let gated = Arc::new(GatedResumedTools::new(HeaderChange {
        set: refreshed.as_object().unwrap().clone(),
        unset: vec!["disallowedTools".into()],
        patch: Default::default(),
    }));
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.resumed_tools = gated.clone();
    let second = SessionDirectory::new(Arc::new(deps));

    // Cold open and thread/resume must remain non-blocking even while resumed_tools is slow.
    let opened =
        awaiting(|| "cold open must not block on resumed_tools".to_owned(), second.open_handle(&id, &CallContext::internal("test"))).await.expect("open");
    awaiting(
        || "thread/resume must not block on resumed_tools".to_owned(),
        opened.request(CoreRequest {
            method: Method("thread/resume"),
            params: json!({ "threadId": id.as_str(), "window": { "lastItems": 32 } }),
            op: None,
            ctx: CallContext::internal("test"),
        }),
    )
    .await
    .expect("resume");

    awaiting(|| "refresh entered".to_owned(), gated.entered.notified()).await;
    assert!(
        mixdog_rt::time::timeout(Duration::from_millis(80), run_started.notified()).await.is_err(),
        "persisted queued prompt must wait for resumed_tools refresh before starting a turn"
    );

    gated.gate.notify_one();
    awaiting(|| "queued turn started after refresh".to_owned(), run_started.notified()).await;

    let header = lock(&seen_header).clone().expect("run captured header");
    assert_eq!(header.get("mcpScopeId"), Some(&json!("scope-refreshed")));
    assert_eq!(header.get("toolSpec"), Some(&json!("mcp-refreshed")));
    assert_eq!(header.get("tools"), Some(&json!([{ "name": "read" }])));
    assert_eq!(header.get("disallowedTools"), None);
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutting_down_resumed_persisted_queue_while_refresh_is_blocked_does_not_deadlock() {
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::bounded::Text;
    use mixdog_store::schema::record::{QueueAction, QueueRecord, Record};

    let rig = Rig::new();
    let first = SessionDirectory::new(rig.deps());
    let created = start_thread(&first).await;
    let id = created.id.clone();
    first.shutdown().await;

    let entry = json!({
        "kind": "prompt",
        "text": "persisted prompt",
        "content": "persisted prompt",
        "enqueuedAt": 1,
        "priority": "next",
    });
    rig.store.append_record(
        &id,
        Record::Queue(QueueRecord {
            qid: Text::try_from("restored-shutdown-1").unwrap(),
            action: QueueAction::Enqueue,
            reason: None,
            op: None,
            entry: Some(Slot::Inline(entry)),
        }),
    );

    let runs = Arc::new(AtomicUsize::new(0));
    let runs_for_script = runs.clone();
    rig.set_script(Arc::new(move |_| {
        let runs = runs_for_script.clone();
        Box::pin(async move {
            runs.fetch_add(1, Ordering::SeqCst);
            RunOutcome::Completed(Default::default())
        })
    }));

    let gated = Arc::new(GatedResumedTools::new(HeaderChange {
        set: json!({ "toolSpec": "late" }).as_object().unwrap().clone(),
        unset: Vec::new(),
        patch: Default::default(),
    }));
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.resumed_tools = gated.clone();
    let second = SessionDirectory::new(Arc::new(deps));
    let opened = second.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    opened.cell.deliver(super::control::Ctl::Resumed);
    awaiting(|| "refresh entered".to_owned(), gated.entered.notified()).await;

    // Shutdown while the refresh gate is still blocked must cancel cleanly without starting the queued turn.
    awaiting(|| "shutdown must not deadlock".to_owned(), second.shutdown()).await;
    assert_eq!(runs.load(Ordering::SeqCst), 0, "queued turn must not start after shutdown cancelled refresh");
}

struct RecordingScopeConfigs {
    resolved: Arc<Mutex<Vec<(String, String)>>>,
}

#[async_trait]
impl mixdog_mcp::scope_runtime::ScopeConfigs for RecordingScopeConfigs {
    async fn resolve(&self, scope: &str, cwd: &str, _only: Option<&str>) -> mixdog_mcp::scope_runtime::Resolved {
        lock(&self.resolved).push((scope.to_owned(), cwd.to_owned()));
        mixdog_mcp::scope_runtime::Resolved { configs: Vec::new(), targets: Vec::new(), data_folders: Vec::new() }
    }
}

fn live_scope_runtime() -> (Arc<mixdog_mcp::McpHub>, Arc<mixdog_mcp::scope_runtime::ScopeRuntime>, Arc<Mutex<Vec<(String, String)>>>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let tokens = mixdog_rt::testing::tokens();
    let io = mixdog_mcp::McpIo { spawn: tokens.spawn_io, durability: tokens.durability_io, cpu: tokens.cpu_bulk };
    let hub = mixdog_mcp::McpHub::new(io, dir.path().join("artifacts"), mixdog_mcp::result::OutputPolicy::default());
    let resolved = Arc::new(Mutex::new(Vec::new()));
    let runtime = mixdog_mcp::scope_runtime::ScopeRuntime::new(hub.clone(), Arc::new(RecordingScopeConfigs { resolved: resolved.clone() }));
    (hub, runtime, resolved, dir)
}

struct LiveScopeResumedTools {
    runtime: Arc<mixdog_mcp::scope_runtime::ScopeRuntime>,
    entered: Arc<Notify>,
    gate: Arc<Notify>,
    calls: Arc<AtomicUsize>,
    next_scopes: Arc<Mutex<std::collections::VecDeque<String>>>,
    tool_spec: &'static str,
    started: Arc<Mutex<Vec<(String, String)>>>,
    discarded: Arc<Mutex<Vec<String>>>,
    discarded_notify: Arc<Notify>,
    /// A cancelled refresh ends only once this is told, or its sender is gone.
    unwinds_after: Arc<Mutex<Option<std::sync::mpsc::Receiver<()>>>>,
}

impl LiveScopeResumedTools {
    fn new(runtime: Arc<mixdog_mcp::scope_runtime::ScopeRuntime>, scopes: &[&str], tool_spec: &'static str) -> Self {
        Self {
            runtime,
            entered: Arc::new(Notify::new()),
            gate: Arc::new(Notify::new()),
            calls: Arc::new(AtomicUsize::new(0)),
            next_scopes: Arc::new(Mutex::new(scopes.iter().map(|s| (*s).to_owned()).collect())),
            tool_spec,
            started: Arc::new(Mutex::new(Vec::new())),
            discarded: Arc::new(Mutex::new(Vec::new())),
            discarded_notify: Arc::new(Notify::new()),
            unwinds_after: Arc::default(),
        }
    }
}

#[async_trait]
impl ResumedTools for LiveScopeResumedTools {
    async fn refreshed(&self, id: &ThreadId, header: &Header) -> Option<HeaderChange> {
        struct DropGuard {
            runtime: Arc<mixdog_mcp::scope_runtime::ScopeRuntime>,
            discarded: Arc<Mutex<Vec<String>>>,
            discarded_notify: Arc<Notify>,
            scope: Option<String>,
            unwinds_after: Arc<Mutex<Option<std::sync::mpsc::Receiver<()>>>>,
        }
        impl Drop for DropGuard {
            fn drop(&mut self) {
                if let Some(scope) = self.scope.take() {
                    if let Some(told) = lock(&self.unwinds_after).take() {
                        let _ = tokio::task::block_in_place(|| told.recv());
                    }
                    self.runtime.release_scope(&scope);
                    lock(&self.discarded).push(scope);
                    self.discarded_notify.notify_waiters();
                }
            }
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        let scope = lock(&self.next_scopes).pop_front().expect("next scope scripted");
        let cwd = header.get("cwd").and_then(serde_json::Value::as_str).unwrap_or("/w").to_owned();
        self.runtime.start(&scope, id.as_str(), &cwd).expect("start fresh scope");
        lock(&self.started).push((scope.clone(), cwd));
        let mut guard = DropGuard {
            runtime: self.runtime.clone(),
            discarded: self.discarded.clone(),
            discarded_notify: self.discarded_notify.clone(),
            scope: Some(scope.clone()),
            unwinds_after: self.unwinds_after.clone(),
        };
        self.entered.notify_one();
        self.gate.notified().await;
        let _ = guard.scope.take();
        let set = json!({
            "mcpScopeId": scope,
            "toolSpec": self.tool_spec,
        })
        .as_object()
        .unwrap()
        .clone();
        Some(HeaderChange { set, unset: Vec::new(), patch: Default::default() })
    }

    fn discard_scope(&self, scope: &str) {
        self.runtime.release_scope(scope);
        lock(&self.discarded).push(scope.to_owned());
        self.discarded_notify.notify_waiters();
    }
}

/// When a delete cancels an in-flight `resumed_tools` refresh and the delete mark write fails (`close_undone`
/// reopens the same cell), the gate is re-armed so a turn already waiting repairs the retired scope against a
/// live `ScopeRuntime` and the cancelled minted scope is released.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_delete_rearms_resumed_tools_and_repairs_scope_before_next_turn() {
    // The refresh is in flight when the delete cancels it and the mark fails: the cancelled minted scope is released,
    // the cell reopens, and the turn that was waiting runs a fresh refresh that installs a live scope.
    {
        let (hub, runtime, _resolved, _dir) = live_scope_runtime();
        let rig = Rig::new();
        let first = SessionDirectory::new(rig.deps());
        let created = start_thread(&first).await;
        let id = created.id.clone();
        runtime.open("retired-del-2", id.as_str(), "/w").await.expect("open initial");
        created
            .request(CoreRequest {
                method: Method("thread/header/patch"),
                params: json!({
                    "threadId": id.as_str(),
                    "set": { "mcpScopeId": "retired-del-2" },
                    "unset": [],
                }),
                op: None,
                ctx: CallContext::internal("test"),
            })
            .await
            .expect("seed retired scope");
        first.shutdown().await;
        runtime.release_unloaded(id.as_str());

        let seen_header: Arc<Mutex<Option<Header>>> = Arc::new(Mutex::new(None));
        let run_started = Arc::new(Notify::new());
        let seen_for_run = seen_header.clone();
        let started_for_run = run_started.clone();
        rig.set_script(Arc::new(move |run| {
            let seen = seen_for_run.clone();
            let started = started_for_run.clone();
            Box::pin(async move {
                *lock(&seen) = Some(run.header.clone());
                started.notify_one();
                run.port.input_durable().await.expect("input durable");
                RunOutcome::Completed(Default::default())
            })
        }));

        let live = Arc::new(LiveScopeResumedTools::new(runtime.clone(), &["minted-cancelled-del", "repaired-after-del-2"], "mcp-repaired-2"));
        let mut deps = rig.deps_parts(rig.store.clone());
        deps.resumed_tools = live.clone();
        let second = SessionDirectory::new(Arc::new(deps));

        let opened = second.open_handle(&id, &CallContext::internal("test")).await.expect("open for use");
        awaiting(|| "first refresh entered".to_owned(), live.entered.notified()).await;
        assert!(runtime.is_open("minted-cancelled-del"));

        // The refresh the delete cancels ends after the reopen: a start that found it ended while the delete still held the
        // thread would be refused.
        let (reopened, unwinds_after) = std::sync::mpsc::channel();
        *lock(&live.unwinds_after) = Some(unwinds_after);
        // A turn already waiting on that refresh: the reopened thread's re-armed gate must start it.
        let handle_for_turn = opened.clone();
        let turn_task = tokio::spawn(async move { turn(&handle_for_turn, "hello across failed delete", "op-del-2").await });
        awaiting(|| "turn_start entered".to_owned(), async {
            while opened.cell.starting_turns.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await;

        rig.store.listed.store(true, Ordering::SeqCst);
        *lock(&rig.store.fail_when) = Some((
            Box::new(|record| {
                matches!(
                    record,
                    mixdog_store::schema::record::Record::Meta(m)
                        if matches!(&m.change, mixdog_store::schema::blob::Slot::Inline(c) if c.set.contains_key(mixdog_store::summary::DELETED))
                )
            }),
            false,
        ));
        let reply = mixdog_core_api::ThreadDirectory::request(
            &second,
            CoreRequest {
                method: Method("thread/delete"),
                params: json!({ "threadId": id.as_str(), "opId": "op-del-fail-2" }),
                op: Some(mixdog_core_api::ids::OpId::from("op-del-fail-2")),
                ctx: CallContext::internal("test"),
            },
        )
        .await
        .expect("delete request");
        assert!(matches!(reply, mixdog_core_api::Reply::Value(serde_json::Value::Bool(false))));
        assert!(lock(&rig.store.fail_when).is_none(), "delete mark write must have been attempted and failed");
        reopened.send(()).expect("the cancelled refresh waits");
        eventually_on!(&[&live.discarded_notify], || (!runtime.is_open("minted-cancelled-del")).then_some(())).await;
        assert!(hub.is_released("minted-cancelled-del"), "cancelled refresh's minted scope must be released without leaking");
        assert!(!runtime.is_open("minted-cancelled-del"));

        // The waiting turn promotes a fresh refresh on the reopened handle, which installs a live open scope.
        awaiting(|| "second refresh entered".to_owned(), live.entered.notified()).await;
        live.gate.notify_one();
        awaiting(|| "turn finished".to_owned(), turn_task).await.expect("turn join");
        awaiting(|| "run started".to_owned(), run_started.notified()).await;

        let header = lock(&seen_header).clone().expect("run captured header");
        assert_eq!(header.get("mcpScopeId"), Some(&json!("repaired-after-del-2")));
        assert!(runtime.is_open("repaired-after-del-2"), "surviving thread must hold a live open scope");

        second.shutdown().await;
        runtime.release(id.as_str());
        hub.close_all().await;
    }
}

/// When `cwd` changes while `refresh_resumed_tools` is minting a replacement
/// scope for the old `cwd`, the narrow CAS must not adopt the stale-cwd scope onto the moved header;
/// it discards the old-cwd scope and refreshes against the current `cwd` so the thread holds a live
/// scope bound to the new folder by turn start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resumed_tools_cwd_change_during_refresh_discards_old_cwd_scope_and_adopts_new_cwd_scope() {
    let (hub, runtime, resolved, _dir) = live_scope_runtime();
    let rig = Rig::new();
    let first = SessionDirectory::new(rig.deps());
    let created = start_thread(&first).await;
    let id = created.id.clone();
    runtime.open("retired-cwd-scope", id.as_str(), "/old-folder").await.expect("open initial");
    created
        .request(CoreRequest {
            method: Method("thread/header/patch"),
            params: json!({
                "threadId": id.as_str(),
                "set": { "cwd": "/old-folder", "mcpScopeId": "retired-cwd-scope" },
                "unset": [],
            }),
            op: None,
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("seed cwd and retired scope");
    first.shutdown().await;
    runtime.release_unloaded(id.as_str());
    assert!(!runtime.is_open("retired-cwd-scope"));

    let seen_header: Arc<Mutex<Option<Header>>> = Arc::new(Mutex::new(None));
    let run_started = Arc::new(Notify::new());
    let seen_for_run = seen_header.clone();
    let started_for_run = run_started.clone();
    rig.set_script(Arc::new(move |run| {
        let seen = seen_for_run.clone();
        let started = started_for_run.clone();
        Box::pin(async move {
            *lock(&seen) = Some(run.header.clone());
            started.notify_one();
            run.port.input_durable().await.expect("input durable");
            RunOutcome::Completed(Default::default())
        })
    }));

    let tracker = Arc::new(LiveScopeResumedTools::new(runtime.clone(), &["scope-old-cwd", "scope-new-cwd"], "mcp-cwd-refreshed"));
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.resumed_tools = tracker.clone();
    let second = SessionDirectory::new(Arc::new(deps));
    let opened = second.open_handle(&id, &CallContext::internal("test")).await.expect("open");

    // First refresh starts a scope for `/old-folder`.
    awaiting(|| "first refresh entered".to_owned(), tracker.entered.notified()).await;
    assert_eq!(*lock(&tracker.started), vec![("scope-old-cwd".to_owned(), "/old-folder".to_owned())]);
    assert!(runtime.is_open("scope-old-cwd"));

    // Move `cwd` to `/new-folder` while the first refresh is still in flight (its cwd hook hits the retired scope).
    opened
        .request(CoreRequest {
            method: Method("thread/header/patch"),
            params: json!({
                "threadId": id.as_str(),
                "set": { "cwd": "/new-folder" },
                "unset": [],
            }),
            op: None,
            ctx: CallContext::internal("cwd-move"),
        })
        .await
        .expect("cwd patch");
    runtime.cwd_changed("retired-cwd-scope", "/new-folder").await;

    // Release first refresh: it conflicts on `cwd`, discards `scope-old-cwd`, and refreshes for `/new-folder`.
    tracker.gate.notify_one();
    awaiting(|| "second refresh entered for new cwd".to_owned(), tracker.entered.notified()).await;
    assert!(!runtime.is_open("scope-old-cwd"), "stale-cwd scope must be discarded before re-refreshing");
    assert!(hub.is_released("scope-old-cwd"), "stale-cwd scope must be released in McpHub");
    assert_eq!(*lock(&tracker.started), vec![("scope-old-cwd".to_owned(), "/old-folder".to_owned()), ("scope-new-cwd".to_owned(), "/new-folder".to_owned())]);

    tracker.gate.notify_one();
    awaiting(|| "settled".to_owned(), opened.resumed_tools.settled()).await;

    let header = opened.cell.header.load_full();
    assert_eq!(header.get("cwd"), Some(&json!("/new-folder")));
    assert_eq!(header.get("mcpScopeId"), Some(&json!("scope-new-cwd")));
    assert!(runtime.is_open("scope-new-cwd"), "new-cwd scope must stay open");
    runtime.await_initial("scope-new-cwd").await;
    assert!(
        lock(&resolved).contains(&("scope-new-cwd".to_owned(), "/new-folder".to_owned())),
        "ScopeRuntime must resolve MCP config for the new folder: {:?}",
        *lock(&resolved)
    );
    assert_eq!(*lock(&tracker.discarded), vec!["scope-old-cwd".to_owned()]);

    let _ = turn(&opened, "hello in new cwd", "op-cwd-1").await;
    awaiting(|| "run started".to_owned(), run_started.notified()).await;
    let run_header = lock(&seen_header).clone().expect("run captured header");
    assert_eq!(run_header.get("cwd"), Some(&json!("/new-folder")));
    assert_eq!(run_header.get("mcpScopeId"), Some(&json!("scope-new-cwd")));

    second.shutdown().await;
    runtime.release(id.as_str());
    hub.close_all().await;
}

/// A cold record release (or idle release) finishing while a concurrent `for_use` open
/// is awaiting pre-admission gates (`resume-tools`) inside `turn_start` must not unload the thread
/// underneath the in-flight start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cold_record_release_does_not_unload_concurrent_use_open_waiting_in_turn_start() {
    let rig = Rig::new();
    let first = SessionDirectory::new(rig.deps());
    let created = start_thread(&first).await;
    let id = created.id.clone();
    first.shutdown().await;

    let ran = Arc::new(AtomicUsize::new(0));
    let ran_for_script = ran.clone();
    rig.set_script(Arc::new(move |run| {
        let ran = ran_for_script.clone();
        Box::pin(async move {
            ran.fetch_add(1, Ordering::SeqCst);
            run.port.input_durable().await.expect("input durable");
            RunOutcome::Completed(Default::default())
        })
    }));

    let gated = Arc::new(GatedResumedTools::new(HeaderChange {
        set: json!({ "toolSpec": "concurrent-use" }).as_object().unwrap().clone(),
        unset: Vec::new(),
        patch: Default::default(),
    }));
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.resumed_tools = gated.clone();
    let second = Arc::new(SessionDirectory::new(Arc::new(deps)));

    // Cold record open loads the thread without promoting it to `for_use`.
    let (cold_handle, opened_cold) = second.open_for_record(&id, &CallContext::internal("ports")).await.expect("cold open");
    assert!(opened_cold);

    // Concurrent use-open promotes the same handle and starts a turn that blocks in `resume-tools`.
    let use_handle = second.open_handle(&id, &CallContext::internal("agent")).await.expect("use open");
    assert!(Arc::ptr_eq(&cold_handle, &use_handle));
    awaiting(|| "resumed_tools entered".to_owned(), gated.entered.notified()).await;

    let start_handle = use_handle.clone();
    let start_id = id.clone();
    let starting = tokio::spawn(async move {
        start_handle
            .request(CoreRequest {
                method: Method("turn/start"),
                params: json!({ "threadId": start_id.as_str(), "opId": "op-race-1", "input": { "prompt": "hi" } }),
                op: Some(mixdog_core_api::ids::OpId::from("op-race-1".to_owned())),
                ctx: CallContext::internal("agent"),
            })
            .await
    });
    // Wait until `turn_start` has entered its pre-admission wait.
    awaiting(|| "turn_start entered".to_owned(), async {
        while use_handle.cell.starting_turns.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await;

    // Both the cold record release and an explicit idle release must keep the promoted, starting thread loaded.
    second.release_cold(&cold_handle).await;
    second.release(&id).await;
    assert!(second.handle(&id).is_some(), "thread must remain loaded while promoted and waiting in turn_start");

    gated.gate.notify_one();
    let reply = awaiting(|| "turn_start joined".to_owned(), starting).await.expect("task ok");
    assert!(reply.is_ok(), "turn_start must succeed without ThreadClosing: {reply:?}");
    eventually_on!(&[&use_handle.cell.stepped], || (ran.load(Ordering::SeqCst) != 0).then_some(())).await;

    second.shutdown().await;
}
