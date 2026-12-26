//! A turn that runs when the core stops, through the production lifecycle, cancel registry and session shutdown: the core's own stop
//! leaves its Goal active for the next start, and the user's stop pauses it, whichever of the two the turn settles behind.

use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use mixdog_core_api::Reply;
use mixdog_core_api::ThreadDirectory;
use mixdog_core_api::ThreadHandle;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::OpId;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::thread::Stop;
use mixdog_core_goal::goal::hooks::GoalViewHooks;
use mixdog_core_goal::goal::js::Goal;
use mixdog_core_goal::goal::recovery::RecoverySummary;
use mixdog_core_goal::goal::recovery::StoredGoals;
use mixdog_core_goal::goal::recovery::recover_active_goals;
use mixdog_core_session::session::RunOutcome;
use mixdog_core_session::session::SessionDirectory;
use mixdog_core_session::session::SessionHandle;
use mixdog_core_session::session::close::SessionClose;
use mixdog_core_session::session::goal_recovery_host::SessionGoalRecovery;
use mixdog_core_session::session::testing::NoProviders;
use mixdog_core_session::session::testing::NoShells;
use mixdog_core_session::session::testing::Rig;
use mixdog_core_session::session::testing::awaiting;
use mixdog_core_session::session::testing::eventually_on_awaiting;
use serde_json::Value;
use serde_json::json;

use super::new_task_cut_flow_tests::idle_wiring;
use super::new_task_cut_flow_tests::runtime;
use super::testing::ManualTimer;
use super::testing::Recorder;
use super::*;
use crate::late_lifecycle::LateLifecycle;

#[derive(Clone, Copy, Debug, PartialEq)]
enum CoreStop {
    Forced,
    Confirmed,
    /// No abort of the running work comes first: the sessions' own close is what ends the turn.
    Fenced,
}

/// What the runs did: the source of each started one's input, and the gates of the first.
#[derive(Default)]
struct Runs {
    started: Mutex<Vec<String>>,
    moved: tokio::sync::Notify,
    aborted: Mutex<bool>,
    /// While set, an aborted run ends only once told.
    unwinding: Mutex<Option<Arc<tokio::sync::Notify>>>,
}

impl Runs {
    fn started(&self) -> Vec<String> {
        self.started.lock().unwrap().clone()
    }

    async fn until_started(&self, count: usize) {
        eventually_on_awaiting(|| format!("{count} run(s), got {:?}", self.started()), &[&self.moved], || (self.started().len() >= count).then_some(())).await;
    }

    async fn until_aborted(&self) {
        eventually_on_awaiting(|| "the run's abort".to_owned(), &[&self.moved], || self.aborted.lock().unwrap().then_some(())).await;
    }
}

/// What started a run: the source of its input row, else its prompt.
fn source(input: &Value, prompt: &impl serde::Serialize) -> String {
    let text = || shown(&serde_json::to_value(prompt).expect("a prompt"));
    input.pointer("/meta/source").and_then(Value::as_str).map_or_else(text, str::to_owned)
}

fn shown(prompt: &Value) -> String {
    prompt.as_str().map_or_else(|| prompt.to_string(), str::to_owned)
}

struct World {
    runtime: tokio::runtime::Runtime,
    rig: Rig,
    runs: Arc<Runs>,
    lifecycle: Arc<Lifecycle>,
    recorder: Arc<Recorder>,
    handle: Arc<SessionHandle>,
    began: Instant,
    _install: tempfile::TempDir,
}

fn session(id: &ThreadId, method: &'static str, params: Value, op: &str) -> CoreRequest {
    let mut params = params;
    params["threadId"] = json!(id);
    params["opId"] = json!(op);
    CoreRequest { method: Method(method), params, op: Some(OpId::from(op)), ctx: person() }
}

fn person() -> CallContext {
    CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, tokio_util::sync::CancellationToken::new())
}

impl World {
    /// A serving core whose one session runs the automatic turn of its new Goal, held until it is aborted.
    fn in_a_goal_turn() -> Self {
        let (runtime, rig, runs) = (runtime(), Rig::new(), Arc::new(Runs::default()));
        rig.set_script(Arc::new({
            let runs = runs.clone();
            move |run| {
                let runs = runs.clone();
                Box::pin(async move {
                    run.port.input_durable().await.expect("input durable");
                    runs.started.lock().unwrap().push(source(&run.input_body, &run.input.prompt));
                    runs.moved.notify_waiters();
                    run.cancel.cancelled().await;
                    *runs.aborted.lock().unwrap() = true;
                    runs.moved.notify_waiters();
                    let unwinding = runs.unwinding.lock().unwrap().clone();
                    if let Some(unwinding) = unwinding {
                        unwinding.notified().await;
                    }
                    RunOutcome::Interrupted
                })
            }
        }));
        let late = Arc::new(LateLifecycle::default());
        let mut deps = rig.deps_parts(rig.store.clone());
        deps.core_work = late.clone();
        deps.start_hold = late.start_hold();
        let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
        directory.set_exit_close(Arc::new(close_of(&directory))).map_err(|_| "bound").expect("bound once");

        let install = tempfile::tempdir().expect("an install");
        let recorder = Arc::new(Recorder::default());
        let stopping = (runtime.handle().clone(), directory.clone());
        let confirmed = directory.clone();
        let core = RuntimeCore::new(CoreWiring {
            cancel: late.cancels().clone(),
            stop_starts: Arc::new(move || confirmed.stop_starts()),
            close_data_handles: Arc::new(move |_| stopping.0.block_on(stopping.1.shutdown_for(FORCED_STOP_TEXT))),
            ..idle_wiring(&runtime, install.path())
        });
        let lifecycle = Lifecycle::with_grace(
            LifecycleConfig { instance_id: "instance-1".into(), version: "1.5.0".into(), runtime_root: install.path().to_owned() },
            Ports { core: Arc::new(core), discovery: recorder.clone(), exiter: recorder.clone() },
            ReleaseBudgets::default(),
            ClientGrace::immediate(),
            ManualTimer::new(),
        );
        lifecycle.set_serving().expect("serving");
        late.bind(lifecycle.clone()).expect("bound once");
        drop(runtime.spawn(late.follow(&lifecycle, |_| {})));

        let (handle, began) = runtime.block_on(async {
            let start = CoreRequest {
                method: Method("thread/start"),
                params: json!({ "opId": "op-start", "kind": "task", "projectPath": "/ws" }),
                op: Some(OpId::from("op-start")),
                ctx: person(),
            };
            let Reply::Subscribe(subscribed) = directory.request(start).await.expect("thread/start") else { panic!("thread/start subscribes") };
            let id = ThreadId::from(subscribed.result["thread"]["id"].as_str().expect("thread id"));
            let handle = directory.handle(&id).expect("loaded");
            let began = Instant::now();
            rig.goals.goal_control(&id, json!({ "action": "create", "objective": "Ship it" })).await.expect("a goal");
            runs.until_started(1).await;
            (handle, began)
        });
        Self { runtime, rig, runs, lifecycle, recorder, handle, began, _install: install }
    }

    fn id(&self) -> &ThreadId {
        ThreadHandle::id(&*self.handle)
    }

    fn stop_core(&self, by: CoreStop) {
        match by {
            CoreStop::Forced => self.lifecycle.request_stop(StopMode::Force, StopReason::UserStop, None).expect("stop"),
            CoreStop::Confirmed => {
                self.lifecycle.stop(StopMode::WhenIdle, StopReason::Update, None).expect("stop");
                let token = self.lifecycle.status().drain.as_ref().expect("the drain waits for the turn").confirm_token.clone();
                self.lifecycle.stop(StopMode::AbortConfirmed, StopReason::Update, Some(&token)).expect("confirmed");
            }
            CoreStop::Fenced => self.lifecycle.fence(FenceReason::LockLost),
        }
    }

    fn stop_turn(&self) {
        let stop = Stop { turn: None, restore_prompt: None, submission_id: None, ctx: person() };
        self.runtime.block_on(self.handle.stop(stop)).expect("the user's stop");
    }

    fn stored(&self) -> StoredGoals {
        StoredGoals::new(self.rig._data.path().join("goals").to_string_lossy().into_owned(), mixdog_rt::testing::tokens().durability_io)
    }

    /// The Goal as the next start finds it.
    fn stored_goal(&self) -> Goal {
        self.runtime.block_on(self.stored().read_snapshot(self.id().as_str())).expect("read").expect("a goal")
    }

    /// The queue as the next start finds it.
    fn stored_queue(&self) -> Vec<(String, Value)> {
        use mixdog_store::schema::blob::Slot;
        use mixdog_store::schema::record::QueueAction;
        use mixdog_store::schema::record::Record;
        let mut queue: Vec<(String, Value)> = Vec::new();
        for (_, record) in self.rig.store.records(self.id()) {
            let Record::Queue(record) = record else { continue };
            let qid = record.qid.as_str().to_owned();
            match (record.action, record.entry) {
                (QueueAction::Enqueue, Some(Slot::Inline(entry))) => queue.push((qid, entry)),
                (QueueAction::Dequeue, _) => queue.retain(|(queued, _)| *queued != qid),
                (_, Some(Slot::Inline(entry))) => queue.iter_mut().filter(|(queued, _)| *queued == qid).for_each(|(_, held)| *held = entry.clone()),
                _ => {}
            }
        }
        queue
    }

    /// The next start over the same files: its Goal recovery, with every run completing at once and the Goal paused by the first.
    fn restart(&self) -> (RecoverySummary, Arc<SessionDirectory>) {
        let (runs, goals) = (self.runs.clone(), self.rig.goals.clone());
        self.rig.set_script(Arc::new(move |run| {
            let (runs, goals) = (runs.clone(), goals.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                goals.goal_control(&run.thread, json!({ "action": "pause" })).await.expect("pause");
                runs.started.lock().unwrap().push(source(&run.input_body, &run.input.prompt));
                runs.moved.notify_waiters();
                RunOutcome::Completed(Default::default())
            })
        }));
        let next = Arc::new(SessionDirectory::new(self.rig.deps()));
        let recovery = SessionGoalRecovery::new(next.clone(), self.stored(), Arc::new(|_: &str| {}));
        (self.runtime.block_on(recover_active_goals(&recovery)), next)
    }
}

fn close_of(directory: &Arc<SessionDirectory>) -> SessionClose {
    let providers = Arc::new(mixdog_ai::registry::providers::ProviderRegistry::new(Arc::new(NoProviders)));
    SessionClose::new(directory.clone(), providers, Arc::new(NoShells), Arc::new(mixdog_tools::fs::ReadState::new(None)))
}

fn number(goal: &Goal, key: &str) -> f64 {
    goal.get(key).and_then(Value::as_f64).unwrap_or_default()
}

fn a_stop_of_the_core_keeps_the_goal(by: CoreStop) {
    let world = World::in_a_goal_turn();
    let ran = Duration::from_millis(30);
    std::thread::sleep(ran);
    world.stop_core(by);
    world.recorder.wait_exit();
    let goal = world.stored_goal();
    assert_eq!((goal.get("status"), number(&goal, "turnCount")), (Some(&json!("active")), 1.0), "{by:?}: {goal:?}");
    let used = number(&goal, "timeUsedMs");
    assert!((ran.as_secs_f64() * 1000.0..=world.began.elapsed().as_secs_f64() * 1000.0).contains(&used), "{by:?}: the clock is settled once: {goal:?}");
    assert_eq!(world.runs.started(), ["goal-continuation"], "{by:?}: the stopping core starts no other turn");

    let (summary, next) = world.restart();
    assert_eq!((summary.found, summary.resumed), (1, 1), "{by:?}: {summary:?}");
    world.runtime.block_on(async {
        world.runs.until_started(2).await;
        let handle = next.handle(world.id()).expect("loaded");
        eventually_on_awaiting(|| "the continued turn's end".to_owned(), &[handle.stepped()], || (!handle.turn_busy()).then_some(())).await;
        awaiting(|| "the next stop".to_owned(), next.shutdown()).await;
    });
    assert_eq!(world.runs.started(), ["goal-continuation"; 2], "{by:?}: the Goal goes on by itself, once");
    assert_eq!(number(&world.stored_goal(), "turnCount"), 2.0, "{by:?}");
}

#[test]
fn a_goal_whose_turn_a_forced_stop_cut_goes_on_after_the_restart() {
    a_stop_of_the_core_keeps_the_goal(CoreStop::Forced);
}

#[test]
fn a_goal_whose_turn_a_confirmed_stop_cut_goes_on_after_the_restart() {
    a_stop_of_the_core_keeps_the_goal(CoreStop::Confirmed);
}

#[test]
fn a_goal_whose_turn_only_the_sessions_close_cut_goes_on_after_the_restart() {
    a_stop_of_the_core_keeps_the_goal(CoreStop::Fenced);
}

/// The user's stop pauses the Goal whether its turn is still settling when the core's stop comes, or the user stops a turn the
/// core's stop is already ending.
#[test]
fn a_goal_the_user_stopped_stays_paused_through_the_cores_stop() {
    for user_first in [true, false] {
        let world = World::in_a_goal_turn();
        let unwinding = Arc::new(tokio::sync::Notify::new());
        *world.runs.unwinding.lock().unwrap() = Some(unwinding.clone());
        if user_first {
            world.stop_turn();
            world.runtime.block_on(world.runs.until_aborted());
            world.stop_core(CoreStop::Forced);
        } else {
            world.stop_core(CoreStop::Confirmed);
            world.runtime.block_on(world.runs.until_aborted());
            world.stop_turn();
        }
        unwinding.notify_one();
        world.recorder.wait_exit();
        let goal = world.stored_goal();
        assert_eq!((goal.get("status"), goal.get("pauseReason")), (Some(&json!("paused")), Some(&json!("cancelled"))), "user first: {user_first}: {goal:?}");
        let (summary, _next) = world.restart();
        assert_eq!(summary.resumed, 0, "user first: {user_first}: {summary:?}");
    }
}

/// The messages that wait behind the turn, one with an attachment, are what the next start finds, whatever stopped the core, as
/// they were at the stop and none held as by the user; resumed, the session runs them in their order, each once.
#[test]
fn the_messages_queued_behind_the_cut_turn_run_after_the_restart() {
    for by in [CoreStop::Forced, CoreStop::Confirmed, CoreStop::Fenced] {
        let world = World::in_a_goal_turn();
        let document =
            json!([{ "type": "text", "text": "look" }, { "type": "file", "mimeType": "application/pdf", "data": "JVBERi0xLjc=", "filename": "r.pdf" }]);
        let sent = [("last", json!("after that"), "later"), ("first", document, "next"), ("second", json!("and this"), "next")];
        for (op, prompt, priority) in &sent {
            let input = json!({ "input": { "prompt": prompt, "options": { "priority": priority, "clientSubmissionId": op } } });
            let queued = world.runtime.block_on(world.handle.request(session(world.id(), "turn/start", input, op))).expect("turn/start");
            assert!(matches!(&queued, Reply::Value(value) if value["kind"] == "queued"), "behind the running turn");
        }
        let waiting = world.stored_queue();
        assert_eq!(waiting.len(), 3);
        world.stop_core(by);
        world.recorder.wait_exit();
        assert_eq!(world.stored_queue(), waiting, "{by:?}");
        assert_eq!(world.runs.started(), ["goal-continuation"], "{by:?}: the stopping core starts none of them");

        let (_, next) = world.restart();
        world.runtime.block_on(async {
            let handle = next.handle(world.id()).expect("loaded");
            handle.request(session(world.id(), "thread/resume", json!({ "window": { "lastItems": 10 } }), "op-resume")).await.expect("resume");
            world.runs.until_started(4).await;
            eventually_on_awaiting(|| "the last turn's end".to_owned(), &[handle.stepped()], || (!handle.turn_busy()).then_some(())).await;
            awaiting(|| "the next stop".to_owned(), next.shutdown()).await;
        });
        let ran = world.runs.started();
        let message = |op: &str| waiting.iter().find(|(_, entry)| entry["options"]["clientSubmissionId"] == op).map(|(_, entry)| shown(&entry["message"]));
        let sources = ["first", "second", "last"].map(|op| message(op).expect("queued"));
        assert!(sources[0].contains("r.pdf") && sources[0].contains("attachmentRef"), "{sources:?}");
        assert_eq!(ran[1..], sources, "{by:?}");
        assert!(world.stored_queue().is_empty(), "{by:?}: each was taken once");
    }
}
