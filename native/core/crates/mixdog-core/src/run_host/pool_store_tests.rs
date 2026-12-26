//! The Agents pool listed over the store: a worker session whose header holds a `worker` row is listed by what the row says
//! and what this daemon runs (`RegistryPoolStore` under `AgentPool::list`), a session with no row is not listed, and a row
//! rewritten through the thread's header is listed as rewritten at the next listing.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;

use mixdog_core_agents::agents::AgentPool;
use mixdog_core_agents::agents::PoolLive;
use mixdog_core_agents::agents::RuntimeEntry;
use mixdog_core_api::domain::mock::MockOwnership;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_ports::ports::threads::ThreadState;
use mixdog_core_session::session::Clock;
use mixdog_core_session::session::SessionDirectory;
use mixdog_core_session::session::StoreThreads;
use mixdog_core_session::session::ThreadStore;
use mixdog_core_session::session::agent_registry::AgentRegistry;
use mixdog_core_session::session::agent_registry::KeptRows;
use mixdog_core_session::session::agent_registry::ReapWindow;
use mixdog_core_session::session::agent_registry::StoreWorkers;
use mixdog_core_session::session::testing::CallCounted;
use mixdog_core_session::session::testing::Rig;
use mixdog_core_session::session::thread_state::SessionThreads;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::pool_inputs::RegistryPoolStore;

pub(super) const NOW: i64 = 1_700_000_000_000;

struct Held;

impl Clock for Held {
    fn now_ms(&self) -> i64 {
        NOW
    }
}

struct NoReap;

impl ReapWindow for NoReap {
    fn terminal_reap_ms(&self, _: &str) -> f64 {
        unreachable!("a listing reads no reap window")
    }
}

struct Live(HashSet<String>);

impl PoolLive for Live {
    fn now(&self) -> f64 {
        NOW as f64
    }
    fn running(&self) -> HashSet<String> {
        self.0.clone()
    }
    fn awaiting_shell(&self) -> HashSet<String> {
        HashSet::new()
    }
    fn live_session(&self, _: &str) -> Option<Arc<Map<String, Value>>> {
        None
    }
    fn runtime_entry(&self, _: &str) -> Option<RuntimeEntry> {
        None
    }
    fn ledger_tokens(&self, _: &[(String, Vec<String>)]) -> HashMap<String, String> {
        HashMap::new()
    }
    fn stall_warn_ms(&self, _: Option<&str>) -> f64 {
        unreachable!("no turn is in flight")
    }
}

pub(super) struct World {
    pool: Arc<AgentPool>,
    pub(super) registry: Arc<AgentRegistry>,
    pub(super) directory: Arc<SessionDirectory>,
    threads: Arc<dyn ThreadState>,
    pub(super) index: mixdog_store::sqlite::SqliteStore,
    _rig: Rig,
    pub(super) data: tempfile::TempDir,
}

async fn world(running: &[&str]) -> World {
    world_over(tempfile::tempdir().expect("a data dir"), running, |store| store).await
}

/// A daemon started over the data dir `data`, its sessions read through what `reads` makes of the thread store.
async fn world_over(data: tempfile::TempDir, running: &[&str], reads: impl FnOnce(Arc<StoreThreads>) -> Arc<dyn ThreadStore>) -> World {
    world_with_reap(data, running, Arc::new(NoReap), reads).await
}

pub(super) async fn world_with_reap(
    data: tempfile::TempDir,
    running: &[&str],
    reap: Arc<dyn ReapWindow>,
    reads: impl FnOnce(Arc<StoreThreads>) -> Arc<dyn ThreadStore>,
) -> World {
    let tokens = mixdog_rt::testing::tokens();
    let root = data.path().to_path_buf();
    let index = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), {
        let root = root.clone();
        move |lane| mixdog_store::sqlite::SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
    })
    .expect("lane")
    .await
    .expect("job ran")
    .expect("index");
    let store =
        Arc::new(StoreThreads::over_data_dir(&root, index.clone(), Arc::new(MockOwnership::default()), tokens.maintenance_io).await.expect("thread store"));
    let rig = Rig::new();
    let directory = Arc::new(SessionDirectory::new(Arc::new(rig.deps_parts(reads(store)))));
    let threads: Arc<dyn ThreadState> = Arc::new(SessionThreads::new(directory.clone()));
    let (state, _) = mixdog_store::state::CoreState::open(tokens.sqlite_writer_thread, tokens.interactive_io, &root.join("core.sqlite")).expect("core state");
    let workers = Arc::new(StoreWorkers::new(index.clone(), threads.clone(), tokens.interactive_io, Arc::new(KeptRows::new(state))));
    directory.set_row_writes(workers.clone()).expect("bind the row writes");
    let registry = Arc::new(AgentRegistry::new(workers, directory.clone(), reap, Arc::new(Held)));
    let live = Live(running.iter().map(|id| (*id).to_owned()).collect());
    let pool = Arc::new(AgentPool::new(Arc::new(RegistryPoolStore::new(registry.clone(), directory.clone())), Arc::new(live)));
    World { pool, registry, directory, threads, index, _rig: rig, data }
}

fn worker_header(id: &str, tag: &str, status: &str) -> Map<String, Value> {
    let mut header = json!({
        "owner": "agent",
        "agent": "worker",
        "title": format!("title of {tag}"),
        "worker": { "tag": tag, "sessionId": id, "agent": "worker", "status": status, "startedAt": NOW - 5000 },
    });
    if status == "idle" {
        header["worker"]["finishedAt"] = json!(NOW - 1000);
    }
    header.as_object().unwrap().clone()
}

async fn listed(world: &World) -> Vec<Value> {
    world.pool.list().await.expect("agent/pool/list")
}

/// The lists a turn on a finished agent publishes, in the order its session makes them: the start counted on the row, the
/// drive, its end, the row settled. The agent reads working from its start to its end and then ended once, under a settle
/// identity of its own; no list shows its last outcome again, as a new one, and none leaves the agent out in between. So it is
/// for a cancelled agent too when the clock tells the new turn no later than the cancel: the same millisecond, or set back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_finished_agent_that_starts_again_reads_working_until_it_has_ended_once() {
    use std::sync::Mutex;

    use mixdog_agent::agent_tool::progress::ToolSilence;
    use mixdog_core_run::run_host::progress::WaitedJobs;
    use mixdog_core_session::eventually_on;
    use mixdog_core_session::session::RunOutcome;
    use mixdog_core_session::session::TurnStarts;
    use mixdog_core_session::session::tests::turn;
    use mixdog_services::task_reports::runtime_state::RuntimeLiveness;

    use super::group_usage_tokens::GroupUsageTokens;
    use super::group_usage_tokens::LedgerIfOpen;
    use super::group_usage_tokens::TokenLedger;
    use super::pool_inputs::AwaitedShells;
    use super::pool_inputs::DirectoryPoolLive;

    struct Nothing;
    impl LedgerIfOpen for Nothing {
        fn if_open(&self) -> Option<Arc<dyn TokenLedger>> {
            None
        }
    }
    impl WaitedJobs for Nothing {
        fn silence(&self, _: &[String], _: i64) -> Option<ToolSilence> {
            None
        }
    }
    impl AwaitedShells for Nothing {
        fn awaited_owners(&self) -> HashSet<String> {
            HashSet::new()
        }
    }
    /// Lists the pool at each boundary the registry is told of, and while the turn is driven.
    struct Boundaries {
        registry: Arc<AgentRegistry>,
        pool: Arc<AgentPool>,
        runtime: tokio::runtime::Handle,
        seen: Mutex<Vec<(Value, Value)>>,
    }
    impl Boundaries {
        fn look(&self) {
            let (pool, runtime) = (self.pool.clone(), self.runtime.clone());
            let rows = std::thread::spawn(move || runtime.block_on(pool.list())).join().expect("the listing thread").expect("agent/pool/list");
            let now = rows.first().map_or((Value::Null, Value::Null), |row| (row["status"].clone(), row["settledAt"].clone()));
            let mut seen = self.seen.lock().unwrap();
            if seen.last() != Some(&now) {
                seen.push(now);
            }
        }
    }
    impl TurnStarts for Boundaries {
        fn turn_started(&self, thread: &ThreadId, turn: &mixdog_core_api::ids::TurnId) {
            self.registry.turn_started(thread, turn);
            self.look();
        }
        fn turn_ending(&self, thread: &ThreadId) {
            self.registry.turn_ending(thread);
            self.look();
        }
        fn turn_settled(&self, thread: &ThreadId) {
            self.look();
            self.registry.turn_settled(thread);
            self.look();
        }
    }

    let id = ThreadId::from("sess_alpha");
    let starts = [
        ("idle", NOW - 1000, json!("completed")),
        ("idle", NOW - 7_200_000, Value::Null),
        ("cancelled", NOW + 5000, json!("cancelled")),
        ("cancelled", NOW, json!("cancelled")),
    ];
    for (status, finished, first) in starts {
        let world = world(&[]).await;
        let liveness = RuntimeLiveness::new();
        let nothing = Arc::new(Nothing);
        let clock: Arc<dyn mixdog_agent::env::Clock> = Arc::new(super::agent_send_world::tests::Now);
        let live = DirectoryPoolLive::new(
            world.directory.clone(),
            liveness.clone(),
            nothing.clone(),
            Arc::new(Held),
            nothing.clone(),
            GroupUsageTokens::new(nothing, Arc::new(|| {})),
            Arc::new(|_| None),
            mixdog_agent::agent_tool::board::JobBoard::new(clock, None, None),
        );
        let pool = Arc::new(AgentPool::new(Arc::new(RegistryPoolStore::new(world.registry.clone(), world.directory.clone())), Arc::new(live)));
        let lists = Arc::new(Boundaries { registry: world.registry.clone(), pool, runtime: tokio::runtime::Handle::current(), seen: Mutex::default() });
        assert!(world._rig.turn_starts.bind(lists.clone()).is_ok());
        let driven = lists.clone();
        world._rig.set_script(Arc::new(move |run| {
            let (liveness, lists) = (liveness.clone(), driven.clone());
            Box::pin(async move {
                let _drive = liveness.dispatched(run.thread.as_str());
                lists.look();
                RunOutcome::Completed(Default::default())
            })
        }));
        let mut header = worker_header(id.as_str(), "alpha", status);
        header["worker"].as_object_mut().unwrap().extend(json!({ "startedTurns": 1, "finishedAt": finished }).as_object().unwrap().clone());
        world.directory.create_with_id(id.clone(), header, json!({})).await.expect("alpha");
        let handle = world.directory.handle(&id).expect("loaded");
        lists.look();
        turn(&handle, "go on", "op-1").await;
        eventually_on!(&[handle.stepped()], || (!handle.run_held() && lists.seen.lock().unwrap().last().is_some_and(|(_, at)| !at.is_null())).then_some(()))
            .await;

        let seen = lists.seen.lock().unwrap().clone();
        let shown: Vec<&Value> = seen.iter().map(|(status, _)| status).collect();
        assert_eq!(shown, [&first, &json!("running"), &json!("completed")], "{seen:?}");
        assert_ne!(seen[0].1, seen[2].1, "the new end has an identity of its own: {seen:?}");
        world.directory.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_worker_session_is_listed_by_its_row_and_by_whether_this_daemon_runs_it() {
    let world = world(&["sess_alpha"]).await;
    world.directory.create_with_id(ThreadId::from("sess_alpha"), worker_header("sess_alpha", "alpha", "running"), json!({})).await.expect("alpha");
    world.directory.create_with_id(ThreadId::from("sess_beta"), worker_header("sess_beta", "beta", "running"), json!({})).await.expect("beta");
    world.directory.create_with_id(ThreadId::from("sess_plain"), json!({ "owner": "agent" }).as_object().unwrap().clone(), json!({})).await.expect("plain");
    let rows = listed(&world).await;
    let shown: Vec<(&str, &str, &str)> =
        rows.iter().map(|row| (row["tag"].as_str().unwrap(), row["sessionId"].as_str().unwrap(), row["status"].as_str().unwrap())).collect();
    assert_eq!(
        shown,
        [("alpha", "sess_alpha", "running"), ("beta", "sess_beta", "unknown")],
        "a row nobody runs is unknown; a session with no row is not listed"
    );
    assert_eq!(rows[0]["title"], "title of alpha", "the session's own title fills what the row lacks");
}

/// A daemon that has loaded none of the worker sessions lists them from the index: no session's record is read, however
/// many there are, and the row holds every member the pool shows of a session (its model parameters among them).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workers_no_daemon_has_loaded_are_listed_from_the_index_and_no_record_is_read() {
    const WORKERS: usize = 40;
    let world = world(&[]).await;
    for n in 0..WORKERS {
        let id = format!("sess_w{n:02}");
        let mut header = worker_header(&id, &format!("w{n}"), "idle");
        header.extend(
            json!({ "provider": "openai-oauth", "model": "gpt-6.2-sol", "modelParameters": { "serviceTier": "ultrafast" } }).as_object().unwrap().clone(),
        );
        // Its outcome already holds its settle identity: the listing has nothing to write.
        header["worker"].as_object_mut().unwrap().extend(json!({ "settledAt": NOW - 1000, "settledTurn": 0 }).as_object().unwrap().clone());
        world.directory.create_with_id(ThreadId::from(id.as_str()), header, json!({})).await.expect("a worker");
    }
    // The daemon that made them stops, and the next one brings each catalog row level with its log as it starts.
    world.directory.shutdown().await;
    world.index.close();
    let mut counted = None;
    let next = world_over(world.data, &[], |store| counted.insert(CallCounted::new(store)).clone()).await;
    next.index.reconciled().await.expect("the index is level with the logs");
    let counted = counted.expect("the daemon reads through the counting store");
    let rows = listed(&next).await;

    assert_eq!(rows.len(), WORKERS);
    assert!(rows.iter().all(|row| row.to_string().contains("ultrafast")), "each row shows its session's model parameters: {}", rows[0]);
    let calls = counted.calls();
    assert_eq!(calls.iter().filter(|call| **call == "listed_rows").count(), 1, "one read of the index answers for them all: {calls:?}");
    assert!(!calls.iter().any(|call| matches!(*call, "read_header" | "read_header_fields" | "read_head")), "a record was read: {calls:?}");
}

/// A session whose header cannot be read (the index holds no row of it, and its record does not open) is not a session
/// without a header. The pool listing, which reads it as a worker's owner, fails with the read's failure instead of
/// listing the worker under an owner it knows nothing of; and a spawn that asks whether that session can be resumed under
/// a tag is answered the failure, not "no such session", so no fresh session takes the tag. A session that is not there at
/// all is still answered as absent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::disallowed_methods, reason = "test setup writes a session folder")]
async fn a_header_that_cannot_be_read_fails_the_pool_listing_and_the_resume_of_its_tag() {
    use mixdog_agent::agent_tool::host::Registry;
    use mixdog_agent::agent_tool::scope::Scope;

    let world = world(&[]).await;
    let owned = |owner: &str| {
        let mut header = worker_header("sess_alpha", "alpha", "idle");
        header.insert("ownerSessionId".into(), owner.into());
        header["worker"].as_object_mut().unwrap().insert("ownerSessionId".into(), owner.into());
        header
    };
    world.directory.create_with_id(ThreadId::from("sess_alpha"), owned("sess_owner"), json!({})).await.expect("alpha");
    // No such owner anywhere: an absent session, and the worker is listed.
    assert_eq!(listed(&world).await.len(), 1, "a worker whose owner is not stored is listed");
    let scope = Scope { caller_session_id: None, host_pid: None };
    let absent = Registry::resumable_tag_session(&*world.registry, "lead", "sess_owner", &scope).await;
    assert!(matches!(absent, Ok(None)), "a session that is not stored cannot be resumed, and that is an answer");

    // The owner's folder is there and does not open as a log: it holds an entry no log has.
    let folder = world.data.path().join("sessions").join("sess_owner");
    std::fs::create_dir_all(&folder).expect("the owner's folder");
    std::fs::write(folder.join("stray.entry"), b"x").expect("the stray entry");

    let why = world.pool.list().await.expect_err("the pool listed a worker whose owner's header could not be read").0;
    assert!(why.contains("header could not be read"), "{why}");
    let resumable = Registry::resumable_tag_session(&*world.registry, "lead", "sess_owner", &scope).await;
    let why = match resumable {
        Err(why) => why,
        Ok(found) => panic!("a session whose header could not be read was answered as resumable or not: found {}", found.is_some()),
    };
    assert!(why.contains("sess_owner") && why.contains("could not be read"), "{why}");
}

/// A worker whose session still owes its sensitive rewrite is held, not failed: a pool listing asked meanwhile waits for
/// the rewrite, as a read waits at the index for a held session, and then answers with the worker's header as the rewrite
/// left it. The record's refusal (`coreMigrating`) is no failure of the listing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_worker_held_for_its_sensitive_rewrite_is_listed_with_its_header_once_the_rewrite_ends() {
    use mixdog_core_session::session::store::SensitiveMarksOf;
    use mixdog_services::memory::sensitive::SensitiveStore;
    const CODE: &str = "482913";
    const BOUND: std::time::Duration = std::time::Duration::from_secs(30);
    let tokens = mixdog_rt::testing::tokens();
    let redacting = |marks: &Arc<SensitiveStore>, store: &Arc<StoreThreads>| assert!(store.redact_with(Arc::new(SensitiveMarksOf::new(marks.clone()))).is_ok());

    let world = world(&[]).await;
    let mut header = worker_header("sess_alpha", "alpha", "idle");
    header.insert("title".into(), format!("the code is {CODE}").into());
    world.directory.create_with_id(ThreadId::from("sess_alpha"), header, json!({})).await.expect("alpha");
    world.directory.shutdown().await;
    world.index.close();
    // The next daemon brings the row level with its log; its session then gains a sensitive value, and the daemon ends
    // before the session's next barrier: the rewrite is owed by the start after it.
    let marks = Arc::new(SensitiveStore::default());
    let level = world_over(world.data, &[], |store| {
        redacting(&marks, &store);
        store
    })
    .await;
    level.index.reconciled().await.expect("the index is level with the logs");
    assert!(listed(&level).await[0]["title"].as_str().is_some_and(|title| title.contains(CODE)), "the worker's title holds the code");
    level.directory.shutdown().await;
    let fill = json!({ "name": "browser", "arguments": { "action": "fill", "input": { "sensitive": true, "text": CODE } } });
    assert!(marks.remember("sess_alpha", &[fill]));
    level.index.close();

    let marks = Arc::new(SensitiveStore::default());
    let (mut threads, mut counted) = (None, None);
    let next = world_over(level.data, &[], |store| {
        redacting(&marks, &store);
        threads = Some(store.clone());
        counted.insert(CallCounted::new(store)).clone()
    })
    .await;
    let (threads, counted) = (threads.expect("the thread store"), counted.expect("the counting store"));
    let owed = threads.owe_marks(tokens.durability_io, None).await.expect("the marks are owed");
    assert_eq!(owed.owed(), 1, "the worker's session owes its rewrite");

    let listing = tokio::spawn({
        let pool = next.pool.clone();
        async move { pool.list().await }
    });
    // The index answers a withheld worker's row without its content, which the pool's documents hold no row of: the
    // listing waits at the index for the worker's rewrite, and has read no record yet.
    assert_eq!(next.index.withheld_workers().await.expect("the withheld set"), ["sess_alpha"], "the worker is withheld");
    let asked = std::time::Instant::now();
    while next.index.rewrite_waits() == 0 {
        assert!(!listing.is_finished(), "the listing answered while the worker's session was held for its rewrite");
        assert!(asked.elapsed() < BOUND, "the listing never waited for the worker's rewrite: store calls {:?}", counted.calls());
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(!listing.is_finished(), "the listing answered while the worker's session was held for its rewrite");

    owed.run(&mixdog_rt::CancellationToken::new()).await.expect("the rewrite runs behind serving");
    let rows = mixdog_rt::time::timeout(BOUND, listing).await.expect("the listing answers once the rewrite ended").expect("the task").expect("agent/pool/list");
    assert_eq!(rows.len(), 1);
    let title = rows[0]["title"].as_str().expect("the worker's header is listed");
    assert!(title.contains("[redacted]") && !title.contains(CODE), "the header as the rewrite left it: {title}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_row_rewritten_through_the_threads_header_is_listed_as_rewritten_right_after() {
    let world = world(&["sess_alpha"]).await;
    world.directory.create_with_id(ThreadId::from("sess_alpha"), worker_header("sess_alpha", "alpha", "running"), json!({})).await.expect("alpha");
    assert_eq!(listed(&world).await[0]["tag"], "alpha");
    let renamed = worker_header("sess_alpha", "renamed", "running");
    world
        .threads
        .patch_header(&ThreadId::from("sess_alpha"), renamed.into_iter().filter(|(key, _)| key == "worker").collect(), Vec::new())
        .await
        .expect("thread/header/patch");
    assert_eq!(listed(&world).await[0]["tag"], "renamed");
}

#[tokio::test]
async fn agent_pool_child_row_tracks_delivery_across_early_preview_and_rerun() {
    use std::sync::atomic::AtomicI64;
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;

    use async_trait::async_trait;
    use mixdog_agent::agent_tool::board::CancelNotice;
    use mixdog_agent::agent_tool::board::Completion;
    use mixdog_agent::agent_tool::board::JobBoard;
    use mixdog_agent::agent_tool::board::JobMeta;
    use mixdog_agent::agent_tool::board::JobOwner;
    use mixdog_agent::agent_tool::board::NewJob;
    use mixdog_agent::agent_tool::flow::early::EarlyNotice;
    use mixdog_agent::agent_tool::flow::notify::NotifyContext;
    use mixdog_agent::agent_tool::flow::reconcile::JobHandle;
    use mixdog_agent::agent_tool::flow::result::WorkerResult;
    use mixdog_agent::agent_tool::flow::seams::OwnerNotify;
    use mixdog_core_agents::agents::PoolStore;
    use mixdog_core_agents::agents::SettleFix;
    use mixdog_tools::exec::TaskNotifier;
    use mixdog_tools::orch::agent::TaskResult;

    struct StepClock(AtomicI64);
    impl mixdog_agent::env::Clock for StepClock {
        fn now_ms(&self) -> i64 {
            self.0.load(Ordering::SeqCst)
        }
    }
    struct AcceptPreview;
    impl OwnerNotify for AcceptPreview {
        fn notify(&self, _: &str, _: &str, _: &Value) -> bool {
            true
        }
    }
    struct ControlledNotifier(tokio::sync::mpsc::UnboundedSender<(String, tokio::sync::oneshot::Sender<bool>)>);
    #[async_trait]
    impl TaskNotifier for ControlledNotifier {
        async fn finished(&self, _: &ThreadId, _: &str, task_id: &str, _: &str, _: String) -> bool {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let _ = self.0.send((task_id.to_owned(), tx));
            rx.await.unwrap_or(false)
        }
    }
    struct SingleRowStore(std::sync::Mutex<Value>);
    #[async_trait]
    impl PoolStore for SingleRowStore {
        async fn agent_index(&self) -> Option<Value> {
            Some(json!({ "workers": [self.0.lock().unwrap().clone()] }))
        }
        async fn lead_index(&self) -> Option<Value> {
            None
        }
        async fn headers(&self, ids: &[String]) -> Vec<Option<Map<String, Value>>> {
            ids.iter().map(|_| None).collect()
        }
        async fn settle_identities(&self, fixes: &[SettleFix]) -> Vec<Value> {
            fixes.iter().map(|fix| fix.candidate.clone()).collect()
        }
    }
    struct BoardLive {
        running: std::sync::Mutex<HashSet<String>>,
        board: JobBoard,
    }
    impl PoolLive for BoardLive {
        fn now(&self) -> f64 {
            NOW as f64
        }
        fn running(&self) -> HashSet<String> {
            self.running.lock().unwrap().clone()
        }
        fn awaiting_shell(&self) -> HashSet<String> {
            HashSet::new()
        }
        fn live_session(&self, _: &str) -> Option<Arc<Map<String, Value>>> {
            None
        }
        fn runtime_entry(&self, _: &str) -> Option<RuntimeEntry> {
            None
        }
        fn ledger_tokens(&self, _: &[(String, Vec<String>)]) -> HashMap<String, String> {
            HashMap::new()
        }
        fn stall_warn_ms(&self, _: Option<&str>) -> f64 {
            90_000.0
        }
        fn delivered(&self, session_id: &str, task_id: Option<&str>) -> bool {
            self.board.session_delivered(session_id, task_id)
        }
    }

    let _tokens = mixdog_rt::testing::tokens();
    let clock = Arc::new(StepClock(AtomicI64::new(NOW - 5_000)));
    let changes = Arc::new(AtomicUsize::new(0));
    let changed_notify = Arc::new(tokio::sync::Notify::new());
    let on_change = {
        let changes = changes.clone();
        let changed_notify = changed_notify.clone();
        Arc::new(move |_: &str| {
            changes.fetch_add(1, Ordering::SeqCst);
            changed_notify.notify_waiters();
        })
    };
    let (delivery_tx, mut delivery_rx) = tokio::sync::mpsc::unbounded_channel();
    let board = JobBoard::new(clock.clone(), Some(Arc::new(ControlledNotifier(delivery_tx))), Some(on_change));
    let store = Arc::new(SingleRowStore(std::sync::Mutex::new(json!({
        "sessionId": "sess_w1",
        "tag": "w1",
        "agent": "worker",
        "ownerSessionId": "lead",
        "status": "running",
        "startedAt": NOW - 5_000,
        "updatedAt": NOW - 1_000,
        "taskId": "t1",
    }))));
    let live = Arc::new(BoardLive { running: std::sync::Mutex::new(HashSet::from(["sess_w1".to_owned()])), board: board.clone() });
    let pool = AgentPool::new(store.clone(), live.clone());
    let is_delivered = |rows: &[Value]| rows[0].get("delivered").and_then(Value::as_bool).unwrap_or(false);
    let set_row = |status: &str, task_id: &str, running: bool| {
        let mut row = store.0.lock().unwrap();
        row["status"] = json!(status);
        row["taskId"] = json!(task_id);
        row["finishedAt"] = if running { Value::Null } else { json!(NOW - 1_000) };
        let mut set = live.running.lock().unwrap();
        set.clear();
        if running {
            set.insert("sess_w1".to_owned());
        }
    };
    let wait_change = |before: usize| {
        let changes = changes.clone();
        let changed_notify = changed_notify.clone();
        async move {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    let notified = changed_notify.notified();
                    tokio::pin!(notified);
                    notified.as_mut().enable();
                    if changes.load(Ordering::SeqCst) > before {
                        return;
                    }
                    notified.await;
                }
            })
            .await
            .expect("on_change wakes pool publisher");
        }
    };

    board
        .register(NewJob {
            task_id: Some("t1".into()),
            operation: "spawn".into(),
            owner: JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() },
            meta: JobMeta { session_id: Some("sess_w1".into()), tag: Some("w1".into()), ..JobMeta::default() },
            ..NewJob::default()
        })
        .unwrap();

    // Header-only early preview card is not delivery.
    let early = EarlyNotice::new(Arc::new(AcceptPreview), clock.clone());
    let handle = JobHandle::new(board.clone(), "t1".into(), "spawn".into(), None);
    assert!(early.notify(
        &handle,
        &WorkerResult { value: json!({ "content": "answer" }), error: None },
        &NotifyContext { caller_session_id: Some("lead".into()), ..NotifyContext::default() },
    ));
    assert!(!is_delivered(&pool.list().await.unwrap()), "running + early preview is undelivered");

    // Completing with notify queues delivery, but row stays undelivered until the notifier actually takes it.
    board.complete("t1", Completion { notify: true, result: Some(TaskResult::Content("answer".into())), ..Completion::new("completed") });
    set_row("completed", "t1", false);
    let (tid, reply) = tokio::time::timeout(std::time::Duration::from_secs(5), delivery_rx.recv()).await.expect("notifier receives t1").unwrap();
    assert_eq!(tid, "t1");
    assert!(!is_delivered(&pool.list().await.unwrap()), "queued delivery before arrival is undelivered");

    // Refused delivery clears notified and keeps the row undelivered.
    reply.send(false).unwrap();
    let scope = mixdog_agent::agent_tool::scope::Scope::default();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while board.get("t1", &scope).is_some_and(|job| job.notified) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("refused delivery clears notified");
    assert!(!is_delivered(&pool.list().await.unwrap()), "refused delivery stays undelivered");

    // Retry via reconcile: still undelivered at hand-off, flips to delivered and wakes on_change on arrival.
    board.reconcile("t1", Completion::new("completed"));
    let (tid, reply) = tokio::time::timeout(std::time::Duration::from_secs(5), delivery_rx.recv()).await.expect("reconcile retries t1").unwrap();
    assert_eq!(tid, "t1");
    assert!(!is_delivered(&pool.list().await.unwrap()), "reconcile hand-off before arrival is undelivered");
    let before_accept = changes.load(Ordering::SeqCst);
    reply.send(true).unwrap();
    wait_change(before_accept).await;
    assert!(is_delivered(&pool.list().await.unwrap()), "accepted delivery is delivered");

    // Re-running the same agent resets delivered to false until the new run delivers or is acknowledged.
    clock.0.fetch_add(1_000, Ordering::SeqCst);
    board
        .register(NewJob {
            task_id: Some("t2".into()),
            operation: "send".into(),
            owner: JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() },
            meta: JobMeta { session_id: Some("sess_w1".into()), tag: Some("w1".into()), ..JobMeta::default() },
            ..NewJob::default()
        })
        .unwrap();
    set_row("running", "t2", true);
    assert!(!is_delivered(&pool.list().await.unwrap()), "re-run while running is undelivered");

    board.complete("t2", Completion { notify: false, result: Some(TaskResult::Content("second".into())), ..Completion::new("completed") });
    set_row("completed", "t2", false);
    assert!(!is_delivered(&pool.list().await.unwrap()), "re-run finished before delivery is undelivered");

    let before_ack = changes.load(Ordering::SeqCst);
    board.acknowledge("t2");
    assert!(changes.load(Ordering::SeqCst) > before_ack, "acknowledge wakes pool publisher");
    assert!(is_delivered(&pool.list().await.unwrap()), "acknowledged re-run is delivered");

    // Cancelled run with pending partial notice is undelivered until its notice actually arrives.
    clock.0.fetch_add(1_000, Ordering::SeqCst);
    board
        .register(NewJob {
            task_id: Some("t3".into()),
            operation: "send".into(),
            owner: JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() },
            meta: JobMeta { session_id: Some("sess_w1".into()), tag: Some("w1".into()), ..JobMeta::default() },
            notify_on_cancel: true,
            ..NewJob::default()
        })
        .unwrap();
    board.cancel("t3", "stopped", CancelNotice::Default);
    set_row("cancelled", "t3", false);
    assert!(!is_delivered(&pool.list().await.unwrap()), "pending cancel is undelivered before partial notice");

    board.settle_cancelled("t3", Some(TaskResult::Content("partial".into())));
    let (tid, reply) = tokio::time::timeout(std::time::Duration::from_secs(5), delivery_rx.recv()).await.expect("cancel notice reaches notifier").unwrap();
    assert_eq!(tid, "t3");
    assert!(!is_delivered(&pool.list().await.unwrap()), "cancel notice hand-off before arrival is undelivered");
    let before_cancel_accept = changes.load(Ordering::SeqCst);
    reply.send(true).unwrap();
    wait_change(before_cancel_accept).await;
    assert!(is_delivered(&pool.list().await.unwrap()), "cancel notice arrival flips to delivered");

    // PartialOnly cancel stays undelivered while pending, and flips delivered when resolved silent with no partial output.
    clock.0.fetch_add(1_000, Ordering::SeqCst);
    board
        .register(NewJob {
            task_id: Some("t4".into()),
            operation: "send".into(),
            owner: JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() },
            meta: JobMeta { session_id: Some("sess_w1".into()), tag: Some("w1".into()), ..JobMeta::default() },
            notify_on_cancel: true,
            ..NewJob::default()
        })
        .unwrap();
    board.cancel("t4", "stopped", CancelNotice::PartialOnly);
    set_row("cancelled", "t4", false);
    assert!(!is_delivered(&pool.list().await.unwrap()), "pending partial-only cancel is undelivered");

    let before_silent = changes.load(Ordering::SeqCst);
    board.settle_cancelled("t4", None);
    assert!(changes.load(Ordering::SeqCst) > before_silent, "silent cancel wakes pool publisher");
    assert!(is_delivered(&pool.list().await.unwrap()), "silent cancel with no partial output is delivered");
}
