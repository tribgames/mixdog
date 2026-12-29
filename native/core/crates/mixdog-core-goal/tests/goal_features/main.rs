//! What a user of the Goal runtime observes: the `/goal` command, the duration rules, the time cap,
//! the turn lifecycle, the continuation decision and what survives a restart.
#![allow(clippy::disallowed_methods, reason = "test harness: it lays out and reads back the temp record files outside any lane")]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::mock::{MockApprovalGate, MockFileService, MockProcessManager, MockProgress};
use mixdog_core_api::domain::tool::{SurfaceKind, Tool, ToolContext, ToolError, ToolIo, ToolPart};
use mixdog_core_goal::goal::session_title::compact_session_title;
use mixdog_core_goal::goal::state::parse_goal_duration;
use mixdog_core_goal::goal::{ContinuationInput, GoalClock, GoalConfig, GoalEnv, GoalRuntime, GoalTimers, Timer, TimerKind};
use mixdog_protocol::{ThreadId, ToolCallId, TurnId};
use mixdog_tools::orch::ports::CallerFacts;
use mixdog_tools::state::goal::GoalTool;
use mixdog_tools::state::todo::{TodoEdit, TodoList, TodoStore};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const MINUTE: f64 = 60_000.0;
const HOUR: f64 = 60.0 * MINUTE;

fn duration_error(input: Value) -> String {
    parse_goal_duration(&input).unwrap_err().message
}

#[test]
fn durations_refuse_what_is_too_short_too_long_or_malformed() {
    assert_eq!(duration_error(json!(0)), "goal duration must be positive");
    assert_eq!(duration_error(json!(-5)), "goal duration must be positive");
    assert_eq!(duration_error(json!("")), "goal duration is required");
    assert!(duration_error(json!("30s")).starts_with("goal duration must be at least 1 minute"));
    assert!(duration_error(json!("soon")).starts_with("goal duration must be at least 1 minute"));
    assert_eq!(duration_error(json!("x30m")), "invalid goal duration: x30m");
    assert_eq!(duration_error(json!("8d")), "goal duration exceeds 7 days");
    assert_eq!(parse_goal_duration(&json!("7d")).unwrap(), 168.0 * HOUR);
}

struct World {
    now: Mutex<f64>,
    timers: Mutex<Vec<(TimerKind, f64, Option<Box<dyn FnOnce() + Send>>)>>,
}

struct Clock(Arc<World>);

impl GoalClock for Clock {
    fn now(&self) -> f64 {
        *self.0.now.lock().unwrap()
    }
    fn monotonic(&self) -> Option<f64> {
        None
    }
}

struct Timers(Arc<World>);

impl GoalTimers for Timers {
    fn after(&self, kind: TimerKind, delay_ms: f64, callback: Box<dyn FnOnce() + Send>) -> Timer {
        self.0.timers.lock().unwrap().push((kind, delay_ms, Some(callback)));
        Timer::new(|| {})
    }
}

struct Rig {
    world: Arc<World>,
    dir: tempfile::TempDir,
    runtime: GoalRuntime,
}

impl Rig {
    fn new() -> Self {
        let world = Arc::new(World { now: Mutex::new(1_800_000_000_000.0), timers: Mutex::default() });
        let dir = tempfile::tempdir().unwrap();
        let runtime = Self::open(&world, &dir);
        Self { world, dir, runtime }
    }

    fn open(world: &Arc<World>, dir: &tempfile::TempDir) -> GoalRuntime {
        let mut config = GoalConfig::new(dir.path().to_string_lossy().into_owned());
        config.suspend_detectable = false;
        let env = GoalEnv {
            clock: Arc::new(Clock(world.clone())),
            timers: Arc::new(Timers(world.clone())),
            titles: None,
            on_storage_error: Arc::new(|error| panic!("storage error: {}", error.message)),
            lane: mixdog_rt::testing::tokens().durability_io,
        };
        GoalRuntime::new(config, env)
    }

    fn pass(&self, ms: f64) {
        *self.world.now.lock().unwrap() += ms;
    }

    async fn say(&self, request: &str) -> Value {
        let answer = self.runtime.control("s1", json!(request)).await.unwrap();
        self.runtime.settled().await;
        answer
    }

    async fn status(&self) -> String {
        let goal = self.runtime.snapshot("s1").await.unwrap().expect("a goal");
        goal["status"].as_str().unwrap().to_owned()
    }
}

struct EmptyTodos;

#[async_trait]
impl TodoStore for EmptyTodos {
    async fn read(&self, _: &ThreadId) -> TodoList {
        TodoList::default()
    }

    async fn update(&self, _: &ThreadId, _: &mut TodoEdit<'_>) -> Result<(), String> {
        unreachable!()
    }

    fn note_user_wait(&self, _: &ThreadId) {}

    fn user_waiting(&self, _: &ThreadId) -> bool {
        false
    }

    fn turn_started(&self, _: &ThreadId) {}
}

struct Facts;

#[async_trait]
impl CallerFacts for Facts {
    async fn is_heartbeat(&self, _: &ThreadId) -> bool {
        false
    }

    async fn is_unattended(&self, _: &ThreadId) -> bool {
        false
    }

    async fn user_available(&self, _: &ThreadId) -> bool {
        true
    }
}

fn goal_tool(runtime: &GoalRuntime) -> GoalTool {
    GoalTool::new(Arc::new(runtime.clone()), Arc::new(EmptyTodos), Arc::new(Facts))
}

fn tool_context() -> ToolContext {
    let tokens = mixdog_rt::testing::tokens();
    ToolContext {
        call_id: ToolCallId::from("goal-call"),
        thread_id: ThreadId::from("s1"),
        turn_id: TurnId::from("goal-turn"),
        tool: "goal".into(),
        cwd: AbsPath::new(std::env::temp_dir()).unwrap(),
        surface: SurfaceKind::Lead,
        cancel: CancellationToken::new(),
        deadline: None,
        progress: Arc::new(MockProgress::default()),
        io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
        approvals: Arc::new(MockApprovalGate::default()),
        files: Arc::new(MockFileService::default()),
        processes: Arc::new(MockProcessManager::default()),
        options: Default::default(),
        review: None,
    }
}

async fn call_goal(tool: &GoalTool, args: Value) -> Result<Value, ToolError> {
    let output = tool.call(&tool_context(), args).await?;
    let Some(ToolPart::Text(text)) = output.parts.into_iter().next() else {
        panic!("goal tool returned no text");
    };
    Ok(serde_json::from_str(&text).expect("goal tool returned JSON"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn creating_a_goal_makes_it_active_with_its_cap_and_reports_the_remaining_time() {
    let rig = Rig::new();
    let answer = rig.say("ship the release --time 2h").await;
    assert_eq!(answer["ok"], json!(true));
    assert_eq!(answer["action"], json!("create"));
    assert_eq!(answer["message"], json!("Goal active · ship the release · 2h remaining"));
    assert_eq!(answer["goal"]["status"], json!("active"));
    assert_eq!(answer["goal"]["timeLimitMs"], json!((2.0 * HOUR) as i64));
    let open_ended = Rig::new().say("tidy up").await;
    assert_eq!(open_ended["message"], json!("Goal active · tidy up · 0m elapsed"));
    rig.runtime.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revising_through_the_goal_tool_updates_status_and_the_next_reminder() {
    let rig = Rig::new();
    let created = rig.say("ship the release without legacy support --time 2h").await;
    let tool = goal_tool(&rig.runtime);

    let revised = call_goal(&tool, json!({ "action": "revise", "objective": "ship the release" })).await.unwrap();
    assert_eq!(revised["goal"]["objective"], json!("ship the release"));
    assert_eq!(revised["goal"]["objectiveRevision"], json!(1));
    assert_eq!(revised["goal"]["title"], json!(compact_session_title("ship the release")));
    assert_eq!(revised["goal"]["status"], json!("active"));
    assert_eq!(revised["goal"]["timeLimitMs"], created["goal"]["timeLimitMs"]);

    let status = call_goal(&tool, json!({ "action": "status" })).await.unwrap();
    assert_eq!(status["goal"]["objective"], json!("ship the release"));
    assert_eq!(status["goal"]["objectiveRevision"], json!(1));

    let continuation = rig.runtime.continuation("s1", ContinuationInput::default()).await.unwrap();
    assert!(continuation.run);
    let prompt = continuation.prompt.unwrap();
    assert!(prompt.contains("<objective>\nship the release\n</objective>"), "{prompt}");
    assert!(!prompt.contains("without legacy support"), "{prompt}");
    drop(tool);
    rig.runtime.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revising_refuses_a_stopped_goal_and_a_missing_goal() {
    let missing = Rig::new();
    let missing_tool = goal_tool(&missing.runtime);
    let missing_error = call_goal(&missing_tool, json!({ "action": "revise", "objective": "new words" })).await.unwrap_err();
    assert_eq!(missing_error.message_for_model, "no Goal exists for this session");
    drop(missing_tool);
    missing.runtime.close().await;

    let rig = Rig::new();
    rig.say("ship it").await;
    rig.say("stop").await;
    let tool = goal_tool(&rig.runtime);
    let stopped_error = call_goal(&tool, json!({ "action": "revise", "objective": "new words" })).await.unwrap_err();
    assert_eq!(stopped_error.message_for_model, "a stopped Goal cannot be changed; create a new Goal");
    drop(tool);
    rig.runtime.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revising_uses_the_shared_objective_validation() {
    let rig = Rig::new();
    rig.say("ship it").await;
    let tool = goal_tool(&rig.runtime);

    for args in [json!({ "action": "revise" }), json!({ "action": "revise", "objective": "   " })] {
        let error = call_goal(&tool, args).await.unwrap_err();
        assert_eq!(error.message_for_model, "goal objective is required");
    }
    let too_long = "x".repeat(4_001);
    let error = call_goal(&tool, json!({ "action": "revise", "objective": too_long })).await.unwrap_err();
    assert_eq!(error.message_for_model, "goal objective exceeds 4000 characters");

    let maximum = "x".repeat(4_000);
    let accepted = call_goal(&tool, json!({ "action": "revise", "objective": maximum })).await.unwrap();
    assert_eq!(accepted["goal"]["objective"], json!(maximum));
    assert_eq!(accepted["goal"]["objectiveRevision"], json!(1));
    drop(tool);
    rig.runtime.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn extending_and_completing_still_work_after_revising() {
    let rig = Rig::new();
    rig.say("ship it --time 1h").await;
    let tool = goal_tool(&rig.runtime);
    call_goal(&tool, json!({ "action": "revise", "objective": "ship it safely" })).await.unwrap();

    let extended = call_goal(&tool, json!({ "action": "extend", "extend_minutes": 30 })).await.unwrap();
    assert_eq!(extended["goal"]["status"], json!("active"));
    assert_eq!(extended["goal"]["timeLimitMs"], json!((90.0 * MINUTE) as i64));
    let status = call_goal(&tool, json!({ "action": "status" })).await.unwrap();
    assert_eq!(status["goal"]["objective"], json!("ship it safely"));
    assert_eq!(status["goal"]["objectiveRevision"], json!(1));

    let completed = call_goal(&tool, json!({ "action": "complete" })).await.unwrap();
    assert_eq!(completed["goal"]["status"], json!("complete"));
    let status = call_goal(&tool, json!({ "action": "status" })).await.unwrap();
    assert_eq!(status["goal"]["objective"], json!("ship it safely"));
    assert_eq!(status["goal"]["objectiveRevision"], json!(1));
    drop(tool);
    rig.runtime.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pause_stops_the_clock_and_resume_restarts_it() {
    let rig = Rig::new();
    rig.say("write the docs").await;
    rig.pass(10.0 * MINUTE);
    let paused = rig.say("pause").await;
    assert_eq!(paused["message"], json!("Goal paused · write the docs"));
    assert_eq!(paused["goal"]["status"], json!("paused"));
    assert_eq!(paused["goal"]["pauseReason"], json!("user"));
    assert_eq!(paused["goal"]["timeUsedMs"], json!((10.0 * MINUTE) as i64));
    rig.pass(5.0 * HOUR);
    let resumed = rig.say("resume").await;
    assert_eq!(resumed["goal"]["status"], json!("active"));
    assert_eq!(resumed["goal"]["timeUsedMs"], json!((10.0 * MINUTE) as i64), "paused time is not spent");
    rig.pass(5.0 * MINUTE);
    let done = rig.say("complete").await;
    assert_eq!(done["message"], json!("Goal complete · write the docs · 15m elapsed"));
    assert_eq!(done["goal"]["status"], json!("complete"));
    let refused = rig.runtime.control("s1", json!("pause")).await.unwrap_err();
    assert_eq!(refused.message, "a completed Goal cannot be paused; edit it or create a new Goal");
    rig.runtime.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_naming_another_goal_is_refused_as_stale() {
    let rig = Rig::new();
    rig.say("first").await;
    let stale = rig.runtime.control("s1", json!({ "action": "pause", "expectedGoalId": "no-such-goal" })).await.unwrap_err();
    assert_eq!(stale.message, "stale Goal update rejected because the active Goal changed");
    assert_eq!(rig.status().await, "active");
    rig.runtime.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_goal_cannot_change_and_clear_removes_the_goal() {
    let rig = Rig::new();
    rig.say("first").await;
    let stopped = rig.say("stop").await;
    assert_eq!(stopped["message"], json!("Goal stopped · first"));
    let refused = rig.runtime.control("s1", json!("resume")).await.unwrap_err();
    assert_eq!(refused.message, "a stopped Goal cannot be changed; create a new Goal");
    let cleared = rig.say("clear").await;
    assert_eq!(cleared["message"], json!("Goal cleared"));
    assert_eq!(rig.say("status").await["message"], json!("No visible Goal for this session"));
    rig.runtime.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn creating_over_a_stalled_goal_asks_for_a_replace_naming_it() {
    let rig = Rig::new();
    let first = rig.say("first").await;
    let id = first["goal"]["id"].as_str().unwrap().to_owned();
    rig.say("pause").await;
    let asked = rig.say("second").await;
    assert_eq!(asked["ok"], json!(false));
    assert_eq!(asked["code"], json!("goal-replace-required"));
    assert!(asked["message"].as_str().unwrap().contains(&format!("/goal --replace={id}")));
    let replaced = rig.say(&format!("--replace={id} second")).await;
    assert_eq!(replaced["ok"], json!(true));
    assert_eq!(replaced["goal"]["objective"], json!("second"));
    rig.runtime.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_time_cap_ends_the_goal_when_its_deadline_fires() {
    let rig = Rig::new();
    rig.say("finish quickly --time 1h").await;
    let deadline = {
        let mut timers = rig.world.timers.lock().unwrap();
        let armed = timers.iter_mut().find(|(kind, ..)| *kind == TimerKind::Deadline).expect("a deadline is armed");
        assert_eq!(armed.1, HOUR);
        armed.2.take().unwrap()
    };
    rig.pass(HOUR);
    deadline();
    rig.runtime.settled().await;
    assert_eq!(rig.status().await, "duration_reached");
    let capped = rig.runtime.snapshot("s1").await.unwrap().unwrap();
    assert_eq!(capped["timeUsedMs"], json!((HOUR) as i64));
    let refused = rig.runtime.control("s1", json!("resume")).await.unwrap_err();
    assert!(refused.message.starts_with("Goal time budget is exhausted"), "{}", refused.message);
    let extended = rig.say("resume 30m").await;
    assert_eq!(extended["goal"]["status"], json!("active"));
    assert_eq!(extended["goal"]["timeLimitMs"], json!((HOUR + 30.0 * MINUTE) as i64));
    rig.runtime.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_capped_goal_arms_its_first_warning_ten_minutes_before_the_cap() {
    let rig = Rig::new();
    rig.say("finish quickly --time 1h").await;
    let timers = rig.world.timers.lock().unwrap();
    let warning = timers.iter().find(|(kind, ..)| *kind == TimerKind::Warning).expect("a warning is armed");
    assert_eq!(warning.1, HOUR - 10.0 * MINUTE + 250.0);
    drop(timers);
    let uncapped = Rig::new();
    uncapped.say("tidy up").await;
    assert!(uncapped.world.timers.lock().unwrap().iter().all(|(kind, ..)| *kind != TimerKind::Warning && *kind != TimerKind::Deadline));
    rig.runtime.close().await;
    uncapped.runtime.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_settled_turn_moves_the_goal_by_how_it_ended() {
    let rig = Rig::new();
    rig.say("long job").await;

    let started = rig.runtime.start_turn("s1").await.unwrap().unwrap();
    assert_eq!(started["turnCount"], json!(1));

    let cancelled = rig.runtime.settle_turn("s1", json!({ "status": "cancelled" })).await.unwrap().unwrap();
    assert_eq!((cancelled["status"].as_str(), cancelled["pauseReason"].as_str()), (Some("paused"), Some("cancelled")));
    rig.say("resume").await;

    rig.runtime.start_turn("s1").await.unwrap();
    let failed = rig.runtime.settle_turn("s1", json!({ "status": "failed", "error": "disk full" })).await.unwrap().unwrap();
    assert_eq!((failed["status"].as_str(), failed["blocker"].as_str()), (Some("blocked"), Some("disk full")));
    rig.say("resume").await;

    rig.runtime.start_turn("s1").await.unwrap();
    let limited = rig.runtime.settle_turn("s1", json!({ "status": "failed", "usageLimited": true })).await.unwrap().unwrap();
    assert_eq!((limited["status"].as_str(), limited["blocker"].as_str()), (Some("usage_limited"), Some("Provider usage limit reached")));
    let id = limited["id"].as_str().unwrap().to_owned();

    let revived = rig.runtime.reactivate_usage_limited("s1", &id, Default::default()).await.unwrap().unwrap();
    assert_eq!(revived["status"], json!("active"));
    let again = rig.runtime.reactivate_usage_limited("s1", &id, Default::default()).await.unwrap();
    assert!(again.is_none(), "only a goal still waiting on the limit is revived");
    rig.runtime.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_idle_session_continues_an_active_goal_and_repeats_the_rules_only_after_a_reset() {
    let rig = Rig::new();
    let wait = |awaiting_work| ContinuationInput { awaiting_work, ..Default::default() };

    let none = rig.runtime.continuation("s1", wait(false)).await.unwrap();
    assert_eq!((none.run, none.reason.as_str()), (false, "missing"));

    rig.say("ship it").await;
    let first = rig.runtime.continuation("s1", wait(false)).await.unwrap();
    assert_eq!((first.run, first.reason.as_str()), (true, "idle"));
    let first_prompt = first.prompt.unwrap();
    assert!(first_prompt.contains("ship it") && first_prompt.contains("Rules:"));

    let second = rig.runtime.continuation("s1", wait(false)).await.unwrap().prompt.unwrap();
    assert!(!second.contains("Rules:"), "the rules are delivered once per goal");
    rig.runtime.reset_continuation_rules("s1").unwrap();
    assert!(rig.runtime.continuation("s1", wait(false)).await.unwrap().prompt.unwrap().contains("Rules:"));

    let running = ContinuationInput { commands: vec!["task-b (3m): cargo build && echo <ok>".into()], ..Default::default() };
    let named = rig.runtime.continuation("s1", running).await.unwrap().prompt.unwrap();
    assert!(named.contains("running in the background:\n- task-b (3m): cargo build &amp;&amp; echo &lt;ok&gt;\nIf the Goal needs"), "{named}");
    assert!(!second.contains("in the background"));

    let waiting = rig.runtime.continuation("s1", wait(true)).await.unwrap();
    assert_eq!((waiting.run, waiting.reason.as_str()), (false, "awaiting-work"));

    rig.say("pause").await;
    let paused = rig.runtime.continuation("s1", wait(false)).await.unwrap();
    assert_eq!((paused.run, paused.reason.as_str()), (false, "paused"));
    rig.runtime.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_automatic_turn_without_a_tool_call_waits_for_the_user() {
    let rig = Rig::new();
    rig.say("ship it").await;
    rig.runtime.start_turn("s1").await.unwrap();
    rig.runtime.settle_turn("s1", json!({ "automatic": true, "toolCalls": 0 })).await.unwrap();
    let held = rig.runtime.continuation("s1", ContinuationInput::default()).await.unwrap();
    assert_eq!((held.run, held.reason.as_str()), (false, "no-progress-wait"));
    rig.runtime.close().await;
}

/// A check-in that ended quietly is no turn of a Goal: one that waits for the user waits on. Any other turn ends the wait.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_quiet_check_in_leaves_the_goal_as_it_was() {
    let rig = Rig::new();
    rig.say("ship it").await;
    let turn = async |detail: Value| {
        rig.runtime.start_turn("s1").await.unwrap();
        rig.runtime.settle_turn("s1", detail).await.unwrap().unwrap()
    };
    let decided = async || rig.runtime.continuation("s1", ContinuationInput::default()).await.unwrap().reason;

    turn(json!({ "automatic": true, "toolCalls": 0 })).await;
    assert_eq!(turn(json!({ "status": "done", "quietCheckIn": true })).await["turnCount"], json!(1));
    assert_eq!(decided().await, "no-progress-wait");
    assert_eq!(turn(json!({ "status": "done" })).await["turnCount"], json!(2));
    assert_eq!(decided().await, "idle");
    rig.runtime.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_next_user_prompt_retires_a_completed_goal() {
    let rig = Rig::new();
    rig.say("ship it").await;
    rig.say("complete").await;
    assert_eq!(rig.status().await, "complete");
    assert!(rig.runtime.archive_completed_on_user_input("s1").await.unwrap().is_none());
    assert!(rig.runtime.snapshot("s1").await.unwrap().is_none());
    rig.runtime.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_goal_survives_a_restart_with_the_time_it_had_used() {
    let rig = Rig::new();
    rig.say("ship it --time 2h").await;
    rig.pass(20.0 * MINUTE);
    rig.say("pause").await;
    rig.runtime.close().await;

    let reopened = Rig::open(&rig.world, &rig.dir);
    let goal = reopened.snapshot("s1").await.unwrap().expect("the goal is still there");
    assert_eq!(goal["objective"], json!("ship it"));
    assert_eq!(goal["status"], json!("paused"));
    assert_eq!(goal["timeUsedMs"], json!((20.0 * MINUTE) as i64));
    reopened.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cached_goal_follows_an_on_disk_replacement_and_removal() {
    let rig = Rig::new();
    rig.say("ship it").await;
    assert_eq!(rig.runtime.snapshot("s1").await.unwrap().unwrap()["objective"], json!("ship it"));
    let path = rig.dir.path().join("goals").join("s1.json");
    let mut doc: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    doc["goal"]["objective"] = json!("swapped by another process");
    std::fs::write(&path, doc.to_string()).unwrap();
    assert_eq!(rig.runtime.snapshot("s1").await.unwrap().unwrap()["objective"], json!("swapped by another process"));
    std::fs::remove_file(&path).unwrap();
    assert_eq!(rig.runtime.snapshot("s1").await.unwrap(), None);
    rig.runtime.close().await;
}

fn on_lane<R: Send + 'static>(job: impl FnOnce(&mixdog_rt::InLane<mixdog_rt::DurabilityIo>) -> R + Send + 'static) -> impl std::future::Future<Output = R> {
    use mixdog_rt::LaneToken;
    let done = mixdog_rt::testing::tokens().durability_io.submit(&mixdog_rt::CancellationToken::new(), job).unwrap();
    async move { done.await.unwrap() }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expiry_cleanup_deletes_only_the_record_it_observed() {
    use mixdog_core_goal::goal::storage;
    let rig = Rig::new();
    rig.say("ship it").await;
    let root = rig.dir.path().join("goals");
    let path = root.join("s1.json");
    let observed = storage::file_stamp(&mixdog_fsio::Unlaned, &path).unwrap();
    let delete = |observed: Option<String>| {
        let root = root.clone();
        on_lane(move |lane| storage::delete_if_unchanged(lane, &root, "s1", &observed).unwrap())
    };
    // An active Goal committed in the record's place after the read stays, and so does one that is itself completed and
    // expired: neither is the record that was observed.
    let mut doc: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    doc["goal"]["objective"] = json!("replaced while the cleanup waited");
    std::fs::write(&path, doc.to_string()).unwrap();
    assert!(!delete(observed.clone()).await);
    assert!(path.exists());
    doc["goal"]["status"] = json!("complete");
    doc["goal"]["completedAt"] = json!(1);
    std::fs::write(&path, doc.to_string()).unwrap();
    assert!(!delete(observed).await);
    assert!(path.exists());
    // The record that was observed is the one removed.
    assert!(delete(storage::file_stamp(&mixdog_fsio::Unlaned, &path).unwrap()).await);
    assert!(!path.exists());
    rig.runtime.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_same_length_replacement_with_the_old_times_changes_the_generation() {
    use mixdog_core_goal::goal::storage;
    let rig = Rig::new();
    rig.say("ship it").await;
    let path = rig.dir.path().join("goals").join("s1.json");
    let before = storage::file_stamp(&mixdog_fsio::Unlaned, &path).unwrap();
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    let swap = path.with_extension("swap");
    std::fs::write(&swap, std::fs::read(&path).unwrap()).unwrap();
    std::fs::File::options().write(true).open(&swap).unwrap().set_modified(modified).unwrap();
    std::fs::rename(&swap, &path).unwrap();
    assert_ne!(storage::file_stamp(&mixdog_fsio::Unlaned, &path).unwrap(), before, "identity and change time tell an atomic replacement");
    rig.runtime.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_runtime_less_snapshot_removes_an_expired_record_it_read() {
    use mixdog_core_goal::goal::storage;
    let rig = Rig::new();
    rig.say("ship it").await;
    rig.say("complete").await;
    let root = rig.dir.path().join("goals");
    let at = *rig.world.now.lock().unwrap() + 10.0 * HOUR;
    let shown = on_lane({
        let root = root.clone();
        move |lane| storage::stored_goal_snapshot_under(lane, &root, "s1", at, 1.0)
    })
    .await;
    assert_eq!(shown, None);
    assert!(!root.join("s1.json").exists());
    rig.runtime.close().await;
}
