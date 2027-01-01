use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::Ordering;

use async_trait::async_trait;
use mixdog_ai::service::admin_route::Obj;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::ids::ThreadId;
use mixdog_services::bots::RoutineKind;
use mixdog_services::bots::WakeHost;
use mixdog_services::bots::delivery::env::DeliveryConfig;
use mixdog_services::bots::delivery::env::HomeAgent;
use mixdog_services::bots::delivery::env::HomeDirectory;
use mixdog_services::bots::delivery::env::HomeThreads;
use mixdog_services::bots::delivery::env::LiveSlot;
use mixdog_services::bots::delivery::env::Presence;
use mixdog_services::bots::delivery::env::RetryTimer;
use mixdog_services::bots::delivery::env::RoomRelay;
use mixdog_services::bots::delivery::env::SleepRetry;
use mixdog_services::bots::delivery::env::ThreadSnapshot;
use mixdog_services::bots::delivery::env::WakeFollow;
use mixdog_services::bots::delivery::home::TaskReport;
use mixdog_services::bots::delivery::queue::Handoffs;
use mixdog_services::bots::delivery::queue::QUEUE_CAPS;
use mixdog_services::bots::delivery::queue::RoutineResultQueue;
use mixdog_services::bots::live::UnattendedRun;
use mixdog_services::bots::live::WakeOptions;
use mixdog_services::bots::live::WakeTurn;
use mixdog_services::bots::state_json::StateJson;
use mixdog_services::scheduler::SystemClock;
use serde_json::Value;
use serde_json::json;

use super::*;
use crate::eventually_on;
use crate::session::Clock;
use crate::session::home_threads::DirectoryHomeThreads;
use crate::session::seams::RunOutcome;
use crate::session::testing::Rig;
use crate::session::testing::lock;
use crate::session::tests::idle;
use crate::session::tests::turn;

struct Main(Obj);

#[async_trait]
impl RouteContext for Main {
    fn resolve_main(&self) -> Result<Obj, String> {
        Ok(self.0.clone())
    }
    async fn resolve_chain_entry(&self, _: &Obj, _: &Obj) -> Result<Obj, String> {
        Err("unused".into())
    }
    async fn ensure_ready(&self, _: &str) -> Result<(), String> {
        Err("unused".into())
    }
    async fn sender(&self, _: &str) -> Result<Option<mixdog_core_domains::domains::ai_admin::chain::RouteSender>, String> {
        Err("unused".into())
    }
}

/// Whose shells a close cancelled.
#[derive(Default)]
struct Hooks {
    shells_cancelled: Mutex<Vec<String>>,
}

impl crate::session::shell_jobs::OwnedShells for Hooks {
    fn cancel_owned(&self, owner: &ThreadId) {
        lock(&self.shells_cancelled).push(owner.as_str().to_owned());
    }
}

/// A home world in which Mixy's home thread does not exist yet: a queued row waits in the queue.
struct NoHomeYet;

#[async_trait]
impl HomeThreads for NoHomeYet {
    async fn load(&self, _: &str) -> Result<Option<ThreadSnapshot>, String> {
        Ok(None)
    }
    async fn append(&self, _: &str, _: Vec<Value>, _: Option<i64>) -> Result<(), String> {
        Err("no home thread".into())
    }
    fn turn_in_flight(&self, _: &str) -> bool {
        false
    }
    async fn session_deleted(&self, _: &str) -> bool {
        false
    }
}

#[async_trait]
impl HomeDirectory for NoHomeYet {
    async fn agent_presence(&self, _: &str) -> Presence {
        Presence::Present
    }
    async fn room_presence(&self, _: &str) -> Presence {
        Presence::Unknown
    }
    async fn home_agent(&self, _: &str) -> HomeAgent {
        HomeAgent::Bot
    }
    async fn mixy_exists(&self) -> bool {
        true
    }
}

#[async_trait]
impl RoomRelay for NoHomeYet {
    async fn relay(&self, _: &str, _: &str, _: WakeOptions, _: WakeFollow) -> Result<Option<WakeTurn>, String> {
        Ok(None)
    }
}

impl RetryTimer for NoHomeYet {
    fn arm(&self, _: std::time::Duration, _: Box<dyn FnOnce() + Send>) {}
}

impl Handoffs for NoHomeYet {
    fn note(&self, _: &Value) {}
    fn end(&self, _: &str) {}
}

/// The home chats' delivery over `routine-results.json` in `dir`.
fn delivery(dir: &std::path::Path) -> (Arc<RoutineResultQueue>, Arc<AgentHomeDelivery>) {
    delivery_into(dir, Arc::new(NoHomeYet), LiveSlot::new(), Arc::new(NoHomeYet))
}

fn delivery_into(
    dir: &std::path::Path,
    threads: Arc<dyn HomeThreads>,
    live: Arc<LiveSlot>,
    retry: Arc<dyn RetryTimer>,
) -> (Arc<RoutineResultQueue>, Arc<AgentHomeDelivery>) {
    let state = StateJson::new(dir.join("routine-results.json"), mixdog_rt::testing::tokens().durability_io);
    let queue = Arc::new(RoutineResultQueue::new(state, 50, QUEUE_CAPS, Arc::new(SystemClock), Arc::new(NoHomeYet)));
    let world = Arc::new(NoHomeYet);
    let home = AgentHomeDelivery::new(threads, world.clone(), live, world, queue.clone(), Arc::new(SystemClock), retry, DeliveryConfig::node(Arc::new(|| 1)));
    (queue, home)
}

/// A provider registry with nothing registered (its release is `mixdog-ai`'s test).
struct NoProviders;

#[async_trait]
impl mixdog_ai::registry::providers::ProviderBuilder for NoProviders {
    async fn build(&self, name: &str, _: &Value) -> Result<Arc<dyn mixdog_core_api::domain::provider::ProviderAdapter>, String> {
        Err(format!("no {name}"))
    }
    async fn custom_key_ids(&self, _: &str) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    fn available(&self, _: &str) -> bool {
        false
    }
    async fn oauth_credentials_usable(&self, _: &str) -> Result<bool, String> {
        Ok(false)
    }
}

fn obj(value: Value) -> Obj {
    value.as_object().cloned().expect("an object")
}

fn host_with(rig: &Rig, main: Value, messages: Arc<AgentHomeDelivery>) -> (Arc<SessionDirectory>, Arc<Hooks>, SessionWakeHost) {
    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    let hooks = Arc::new(Hooks::default());
    let providers = Arc::new(mixdog_ai::registry::providers::ProviderRegistry::new(Arc::new(NoProviders)));
    let read_state = Arc::new(mixdog_tools::fs::ReadState::new(None));
    let close = SessionClose::new(directory.clone(), providers, hooks.clone(), read_state);
    let host = SessionWakeHost::new(directory.clone(), Arc::new(close), Arc::new(Main(obj(main))), messages);
    (directory, hooks, host)
}

fn host(rig: &Rig, main: Value) -> (Arc<SessionDirectory>, Arc<Hooks>, SessionWakeHost) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (_, messages) = delivery(dir.path());
    host_with(rig, main, messages)
}

fn profile() -> Value {
    json!({ "ownerAgentId": "lead", "sourceType": "exec", "sourceName": "heartbeat" })
}

/// Lead pinned to B: the heartbeat's hidden session is created on the Lead route through B.
#[tokio::test(start_paused = true)]
async fn a_heartbeat_session_keeps_the_lead_routes_account_pin() {
    let rig = Rig::new();
    let (directory, _, wake) = host(&rig, json!({ "provider": "anthropic", "model": "opus", "account": "acct-b" }));
    let lead = wake.lead_route().await.unwrap().expect("a Lead route");
    let id = wake.create_hidden_session(&lead, &profile()).await.unwrap();
    let header = directory.stored_header(&ThreadId::from(id.as_str())).await.expect("created");
    assert_eq!((header.get("model"), header.get("account")), (Some(&json!("opus")), Some(&json!("acct-b"))));
}

/// The hidden session is Mixy's agent-mode exec run on the Lead route, fenced to the heartbeat
/// tools; its close writes the tombstone, unloads it, and a second close or an unknown id still
/// answers closed.
#[tokio::test(start_paused = true)]
async fn a_hidden_session_is_created_as_mixys_exec_run_and_closed_with_a_tombstone() {
    let rig = Rig::new();
    let (directory, hooks, wake) = host(&rig, json!({}));
    let lead = json!({ "provider": "anthropic", "model": "opus", "effort": "high" });
    let id = wake.create_hidden_session(&lead, &profile()).await.unwrap();
    let thread = ThreadId::from(id.as_str());
    let header = directory.stored_header(&thread).await.expect("created");
    for (key, want) in [
        ("provider", json!("anthropic")),
        ("model", json!("opus")),
        ("effort", json!("high")),
        ("owner", json!("cli")),
        ("agent", json!("lead")),
        ("lane", json!("cli")),
        ("sourceType", json!("exec")),
        ("sourceName", json!("heartbeat")),
        ("ownerAgentId", json!("lead")),
        ("sessionMode", json!("agent")),
        ("fast", json!(false)),
        ("modelParameters", json!({})),
        ("toolProfile", json!("heartbeat")),
        ("schemaAllowedTools", json!(["session", "setup", "load_tool"])),
    ] {
        assert_eq!(header.get(key), Some(&want), "{key}");
    }
    assert!(header.get("autoEffort").is_none(), "hidden session never writes legacy autoEffort");

    let loaded = directory.handle(&thread).expect("loaded");
    assert!(wake.close_hidden_session(&id).await.unwrap());
    assert_eq!(*lock(&hooks.shells_cancelled), std::slice::from_ref(&id), "the shells it owns are cancelled");
    eventually_on!(&[&loaded.cell.stepped, directory.left()], || directory.handle(&thread).is_none().then_some(())).await;
    // Loaded again: the header as its records fold it.
    let reopened = directory.open_handle(&thread, &CallContext::internal("test")).await.expect("the tombstone stays");
    let closed = reopened.cell.header.load_full();
    assert_eq!(
        (closed["closed"].clone(), closed["status"].clone(), closed["closedReason"].clone(), closed["generation"].clone()),
        (json!(true), json!("closed"), json!("heartbeat-finished"), json!(1))
    );
    assert_eq!(closed["updatedAt"], json!(rig.clock.now_ms()));
    assert!(wake.close_hidden_session(&id).await.unwrap(), "a re-close lands");
    let again = reopened.cell.header.load_full();
    assert_eq!((again["generation"].clone(), again["updatedAt"].clone()), (json!(1), closed["updatedAt"].clone()), "a re-close keeps the tombstone");
    assert!(wake.close_hidden_session("sess_never_made").await.unwrap(), "nothing is left to close");
}

/// The close aborts the running turn with `closeSession`'s text and drops the queued input;
/// the session unloads once that turn has ended.
#[tokio::test(start_paused = true)]
async fn a_close_ends_the_running_turn_drops_the_queue_and_unloads_after_it() {
    let rig = Rig::new();
    let aborted: Arc<Mutex<Option<String>>> = Arc::default();
    let seen = aborted.clone();
    rig.set_script(Arc::new(move |run| {
        let seen = seen.clone();
        Box::pin(async move {
            run.cancel.cancelled().await;
            *lock(&seen) = Some(run.signal.reason());
            RunOutcome::Interrupted
        })
    }));
    let (directory, _, wake) = host(&rig, json!({}));
    let id = wake.create_hidden_session(&json!({ "provider": "anthropic", "model": "opus" }), &profile()).await.unwrap();
    let thread = ThreadId::from(id.as_str());
    let handle = directory.handle(&thread).expect("loaded");
    turn(&handle, "beat", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load().is_some().then_some(())).await;
    assert_eq!(turn(&handle, "later", "op-2").await["kind"], json!("queued"));
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queued.load().len() == 1).then_some(())).await;

    assert!(wake.close_hidden_session(&id).await.unwrap());
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(lock(&aborted).as_deref(), Some(format!("Session \"{id}\" closed: closeSession (reason=heartbeat-finished)").as_str()));
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&thread).is_none().then_some(())).await;
    assert!(handle.cell.queued.load().is_empty(), "the queued input went with the close");
}

/// A tombstone that does not land reports the close failed and leaves the session as it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tombstone_that_does_not_land_leaves_the_session_open() {
    let rig = Rig::new();
    let (directory, _, wake) = host(&rig, json!({}));
    let id = wake.create_hidden_session(&json!({ "provider": "anthropic", "model": "opus" }), &profile()).await.unwrap();
    let thread = ThreadId::from(id.as_str());
    rig.store.fail_next.store(true, Ordering::SeqCst);
    assert!(!wake.close_hidden_session(&id).await.unwrap());
    let handle = directory.handle(&thread).expect("still loaded");
    assert_ne!(handle.cell.header.load().get("closed"), Some(&json!(true)));
}

/// The live surface over a directory. `busy_first`: a person's turn begins between the relay's look at the home and its wake,
/// and another prompt is queued behind the wake.
struct Surface {
    directory: Arc<SessionDirectory>,
    busy_first: bool,
    wakes: Mutex<Vec<String>>,
}

#[async_trait]
impl mixdog_services::bots::live::LiveSurface for Surface {
    fn busy(&self, session: &str) -> bool {
        self.directory.thread_busy(&ThreadId::from(session))
    }
    async fn notice(&self, _: &str, _: Value) -> Result<bool, String> {
        Ok(false)
    }
    async fn wake(&self, session: &str, prompt: &str, options: WakeOptions) -> Result<Option<WakeTurn>, String> {
        let thread = ThreadId::from(session);
        lock(&self.wakes).push(options.id.clone());
        let Some(handle) = self.directory.handle(&thread) else { return Ok(None) };
        if self.busy_first {
            turn(&handle, "user work", "op-work").await;
        }
        let settled = self.directory.wake_turn(&thread, prompt, &options.id, options.hop, options.run).await;
        if self.busy_first {
            let run = Some(UnattendedRun { kind: RoutineKind::Schedule, name: "other".into() });
            self.directory.wake_turn(&thread, "behind it", "behind", 0, run).await.expect("queued");
        }
        Ok(settled.map(|settled| WakeTurn { settled }))
    }
}

/// A run's wake the core stopped over while it was queued runs once after the restart, with its run's limits and depth and
/// ahead of what was queued behind it, though no client resumes the home, and its end retires the batch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wake_still_queued_at_a_restart_runs_once_and_settles_its_batch() {
    let rig = Rig::new();
    let ran: Arc<Mutex<Vec<Value>>> = Arc::default();
    let record = ran.clone();
    rig.set_script(Arc::new(move |run| {
        let record = record.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let of = run.restored_routine.as_ref().map(|routine| routine.name.clone());
            let content = run.input_body["content"].as_str().unwrap_or_default().to_owned();
            lock(&record).push(json!([of, run.unattended, run.input_body["meta"]["transcript"]["hop"]]));
            if content == "user work" {
                run.cancel.cancelled().await;
                return RunOutcome::Interrupted;
            }
            RunOutcome::Completed(Box::default())
        })
    }));
    let dir = tempfile::tempdir().expect("temp dir");
    let home = "sess_home_scout";
    let id = ThreadId::from(home);
    let start = |busy_first| {
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        let surface = Arc::new(Surface { directory: directory.clone(), busy_first, wakes: Mutex::default() });
        let live = LiveSlot::new();
        live.set(Some(surface.clone()));
        let (queue, messages) = delivery_into(dir.path(), Arc::new(DirectoryHomeThreads::new(directory.clone())), live, Arc::new(SleepRetry));
        (directory, surface, queue, messages)
    };

    let (directory, surface, queue, messages) = start(true);
    let header = json!({ "agent": "scout", "provider": crate::session::tests::ROUTE_PROVIDER, "model": crate::session::tests::ROUTE_MODEL });
    directory.create_with_id(id.clone(), obj(header), json!({})).await.expect("the home chat");
    let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("opened");
    let report = TaskReport {
        run_id: "run_1".into(),
        task_session_id: "sess_task".into(),
        title: "Build".into(),
        status: "completed".into(),
        text: "Green.".into(),
        hop: 3.0,
        run: Some(UnattendedRun { kind: RoutineKind::Webhook, name: "hook".into() }),
        ..TaskReport::default()
    };
    messages.enqueue_task("scout", &report).await.expect("queued");
    eventually_on!(&[&handle.cell.stepped], || {
        (handle.cell.queue.load().len() == 2 && handle.cell.unacked.load(Ordering::SeqCst) == 0 && lock(&ran).len() == 1).then_some(())
    })
    .await;
    let batch = lock(&surface.wakes)[0].clone();
    drop(handle);
    directory.shutdown().await;
    // What the stop itself makes of the wake is done before the next process reads the queue.
    messages.drain(home).wait().await;
    assert_eq!(queue.wakes(home).await.unwrap().batches[0]["id"], json!(batch), "the stop kept the batch under its id");

    let (directory, surface, queue, messages) = start(false);
    let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("read");
    assert_eq!((handle.cell.queue.load().len(), lock(&ran).len()), (2, 1), "a read starts nothing");
    assert!(!directory.thread_busy(&id), "nor does it keep the relay waiting");
    messages.recover().await.expect("recovered");
    eventually_on!(&[&handle.cell.stepped], || (lock(&ran).len() == 3 && handle.cell.queue.load().is_empty() && idle(&handle)).then_some(())).await;
    assert_eq!(*lock(&ran), [json!([null, false, null]), json!(["hook", true, 3]), json!(["other", true, null])]);
    assert_eq!(*lock(&surface.wakes), [batch], "one submission, under the stored id");
    mixdog_rt::time::timeout(std::time::Duration::from_secs(20), async {
        while !queue.wakes(home).await.unwrap().batches.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("its end retired the batch");
    directory.shutdown().await;
}

/// Her reply is queued for her home chat as `deliverAgentMessage` queues it; an empty reply is
/// refused with its text.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_reaches_the_delivery_queue() {
    let rig = Rig::new();
    let dir = tempfile::tempdir().expect("temp dir");
    let (queue, messages) = delivery(dir.path());
    let (_, _, wake) = host_with(&rig, json!({}), messages);
    wake.deliver("lead", "heartbeat_sess_open", "  Two builds are red.\n").await.unwrap();
    let home = mixdog_services::bots::ids::agent_home_session_id("lead").expect("Mixy's home");
    let items = queue.items(&home).await.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(
        (items[0]["runId"].clone(), items[0]["kind"].clone(), items[0]["text"].clone()),
        (json!("heartbeat_sess_open"), json!("agent-message"), json!("Two builds are red."))
    );
    assert_eq!(wake.deliver("lead", "heartbeat_sess_open", "  ").await, Err("agent message: runId and text required".to_owned()));
}
