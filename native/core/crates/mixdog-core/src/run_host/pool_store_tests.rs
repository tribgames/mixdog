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
    World { pool, registry, directory, index, _rig: rig, data }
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
