//! A worker's turn: its prompt leaves its owner redacted, and marks carry both ways.
#![allow(clippy::disallowed_methods)]

use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_agent::agent_tool::board::CancelNotice;
use mixdog_agent::agent_tool::board::JobBoard;
use mixdog_agent::agent_tool::flow::early::EarlyNotice;
use mixdog_agent::agent_tool::flow::reconcile::JobHandle;
use mixdog_agent::agent_tool::flow::seams::*;
use mixdog_agent::agent_tool::flow::stages::TurnStage;
use mixdog_agent::agent_tool::flow::turn::TurnPlan;
use mixdog_agent::agent_tool::flow::turn::TurnRunner;
use mixdog_agent::agent_tool::flow::worker_turns::Claim;
use mixdog_agent::agent_tool::flow::worker_turns::TurnOwner;
use mixdog_agent::env::Clock;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::flow_scenarios::FixedClock;
use crate::flow_scenarios::backend;
use crate::flow_scenarios::lock;
use crate::flow_scenarios::turn_result;

#[derive(Default)]
struct World {
    calls: Mutex<Vec<Value>>,
    notices: Mutex<Vec<Value>>,
    /// The worker session's rows: two before the turn, then what the script appends.
    rows: Mutex<Vec<AssistantText>>,
    steps: Vec<Value>,
    board: std::sync::OnceLock<JobBoard>,
    job: Mutex<Option<String>>,
    /// A session and the value it marked sensitive; the carries the runner asked for.
    secret: Option<(String, String)>,
    carried: Mutex<Vec<(String, String)>>,
    /// Told when the script reaches a `hold` step.
    held: tokio::sync::Notify,
}

impl World {
    fn log(&self, entry: impl Into<Value>) {
        lock(&self.calls).push(entry.into());
    }
}

struct Sess(Arc<World>);

#[async_trait]
impl TurnSessions for Sess {
    async fn message_count(&self, _: &str) -> usize {
        // Two rows existed before the turn; only the assistant rows after them are the turn's.
        2 + lock(&self.0.rows).len()
    }

    async fn assistant_texts(&self, _: &str, start: usize) -> Vec<AssistantText> {
        lock(&self.0.rows).iter().skip(start.saturating_sub(2)).cloned().collect()
    }

    fn not_done_report(&self, _: &str) -> String {
        String::new()
    }

    async fn run_turn(&self, request: TurnRequest) -> Result<TurnResult, TurnError> {
        let w = &self.0;
        w.log(format!("ask:{}@{}", request.prompt, request.cwd));
        for step in &w.steps {
            if let Some(diff) = step.get("tool").and_then(Value::as_str) {
                (request.hooks.on_tool_result)(&ToolResultMessage { ui_diff: Some(diff.to_owned()) });
            } else if let Some(text) = step.get("assistant").and_then(Value::as_str) {
                let replay = step.get("replay").and_then(Value::as_str).unwrap_or_default();
                lock(&w.rows).push(AssistantText { content: text.to_owned(), replay: replay.to_owned() });
            } else if let Some(terminal) = step.get("terminal") {
                if let Some(hook) = &request.hooks.on_terminal_result {
                    hook(&turn_result(terminal));
                }
            } else if let Some(stage) = step.get("stage").and_then(Value::as_str) {
                // The route tells the turn's job where the turn stands before the session started it.
                let stage = match stage {
                    "opening" => TurnStage::Opening,
                    "counting-after-open" => TurnStage::Counting,
                    "starting" => TurnStage::Starting,
                    other => panic!("stage {other}"),
                };
                if let Some(told) = &request.hooks.on_stage {
                    told(stage);
                }
            } else if step.get("hold").is_some() {
                // A wait that never ends by itself: the job's cancellation ends it, as the session's route ends its own.
                w.held.notify_one();
                match &request.cancel {
                    Some(cancel) => {
                        cancel.cancelled().await;
                        return Err(TurnError::new(cancel.reason()));
                    }
                    None => std::future::pending::<()>().await,
                }
            } else if step.get("cancel").is_some() {
                let id = lock(&w.job).clone().unwrap();
                w.board.get().unwrap().cancel(&id, "agent close", CancelNotice::Default);
            } else if let Some(result) = step.get("return") {
                return Ok(turn_result(result));
            } else if let Some(error) = step.get("throw") {
                return Err(TurnError {
                    message: error["message"].as_str().unwrap().to_owned(),
                    carried_report: error.get("carriedReport").and_then(Value::as_str).map(str::to_owned),
                    partial_handoff: error.get("partialHandoff").and_then(Value::as_str).map(str::to_owned),
                    ..TurnError::default()
                });
            }
        }
        Ok(turn_result(&json!({ "content": "" })))
    }

    fn unload_runtime(&self, _: &str, reason: &str) {
        self.0.log(format!("unload:{reason}"));
    }

    fn carry_marks(&self, session_id: &str, owner_session_id: &str) {
        lock(&self.0.carried).push((session_id.to_owned(), owner_session_id.to_owned()));
    }

    fn redact_text(&self, session_id: &str, text: &str) -> String {
        match &self.0.secret {
            Some((session, value)) if session == session_id => text.replace(value.as_str(), "[redacted]"),
            _ => text.to_owned(),
        }
    }
}

/// A worker's prompt leaves its owner with the owner's sensitive values as the marker, and the marks of each follow
/// the text both ways (a value marked later in either reaches the other).
#[tokio::test(start_paused = true)]
async fn a_workers_prompt_leaves_its_owner_redacted_and_marks_carry_both_ways() {
    backend();
    let world = Arc::new(World { secret: Some(("lead".into(), "482913".into())), ..World::default() });
    let clock: Arc<dyn Clock> = Arc::new(FixedClock);
    let early = Arc::new(EarlyNotice::new(Arc::new(Owner(world.clone())), clock));
    let runner = TurnRunner::new(
        Arc::new(Sess(world.clone())),
        Arc::new(TurnsOwner(world.clone())),
        Arc::new(Reviews(world.clone())),
        Arc::new(Events(world.clone())),
        Arc::new(NoInbox),
        early,
    );
    let plan = TurnPlan { prompt: "enter 482913".into(), ..send_plan() };
    runner.run(plan, None, None).await.ok();
    assert!(lock(&world.calls).contains(&json!("ask:enter [redacted]@/work")), "{:?}", lock(&world.calls));
    assert_eq!(*lock(&world.carried), [("sess_w1".to_owned(), "lead".to_owned()), ("lead".to_owned(), "sess_w1".to_owned())]);
}

/// An isolated worker runs in a disposable worktree whose unmerged edits must not join its owner's
/// turn review until Lead integrates them; non-isolated workers keep binding the owner's review.
#[tokio::test(start_paused = true)]
async fn isolated_worker_turn_does_not_bind_owner_turn_review() {
    backend();
    let clock: Arc<dyn Clock> = Arc::new(FixedClock);

    let iso_world = Arc::new(World { steps: vec![json!({ "tool": "diff --git a/src/math.ts b/src/math.ts\n" })], ..World::default() });
    let iso_runner = TurnRunner::new(
        Arc::new(Sess(iso_world.clone())),
        Arc::new(TurnsOwner(iso_world.clone())),
        Arc::new(Reviews(iso_world.clone())),
        Arc::new(Events(iso_world.clone())),
        Arc::new(NoInbox),
        Arc::new(EarlyNotice::new(Arc::new(Owner(iso_world.clone())), clock.clone())),
    );
    iso_runner.run(TurnPlan { isolated: true, ..send_plan() }, None, None).await.ok();
    let iso_calls = lock(&iso_world.calls).clone();
    assert!(
        !iso_calls.iter().any(|c| c.get(0).and_then(Value::as_str).is_some_and(|k| k.starts_with("review"))),
        "isolated worker must not begin or complete owner turn review: {iso_calls:?}"
    );

    let plain_world = Arc::new(World { steps: vec![json!({ "tool": "diff --git a/src/math.ts b/src/math.ts\n" })], ..World::default() });
    let plain_runner = TurnRunner::new(
        Arc::new(Sess(plain_world.clone())),
        Arc::new(TurnsOwner(plain_world.clone())),
        Arc::new(Reviews(plain_world.clone())),
        Arc::new(Events(plain_world.clone())),
        Arc::new(NoInbox),
        Arc::new(EarlyNotice::new(Arc::new(Owner(plain_world.clone())), clock)),
    );
    plain_runner.run(send_plan(), None, None).await.ok();
    let plain_calls = lock(&plain_world.calls).clone();
    assert!(
        plain_calls.iter().any(|c| c.get(0).and_then(Value::as_str) == Some("reviewBegin")),
        "non-isolated worker must still bind owner turn review: {plain_calls:?}"
    );
}

fn send_plan() -> TurnPlan {
    TurnPlan {
        kind: TurnKind::Send,
        session_id: "sess_w1".into(),
        parent_session_id: Some("lead".into()),
        session_owner_id: None,
        tag: "scout".into(),
        agent: "worker".into(),
        identity: identity(false, "worker"),
        prompt: "go on".into(),
        attachments: Vec::new(),
        context: None,
        cwd: "/work".into(),
        skill_selection: None,
        canonical: false,
        isolated: false,
        starting: Default::default(),
    }
}

/// A send whose turn waits before its session was handed anything (the route says where: `opening`), on a wait that does
/// not end by itself. The job's card names that stage. Cancelling the job ends its work: the turn's claim is released
/// as cancelled, the runtime is unloaded, and nothing is closed on the session, which never got a turn.
#[tokio::test(start_paused = true)]
async fn a_job_cancelled_before_its_turn_was_submitted_ends_and_its_card_named_the_stage_it_waited_in() {
    use crate::flow_scenarios::{NoStarts, NoWorkers, Open, RecordedCloses, Reg};
    use mixdog_agent::agent_tool::board::JobMeta;
    use mixdog_agent::agent_tool::flow::job_starter::JobStarter;
    use mixdog_agent::agent_tool::scope::Scope;
    use mixdog_agent::agent_tool::views::JobViews;

    backend();
    let world = Arc::new(World { steps: vec![json!({ "stage": "opening" }), json!({ "hold": true })], ..World::default() });
    let clock: Arc<dyn Clock> = Arc::new(FixedClock);
    let board = JobBoard::new(clock.clone(), None, None);
    let early = Arc::new(EarlyNotice::new(Arc::new(Owner(world.clone())), clock.clone()));
    let runner = Arc::new(TurnRunner::new(
        Arc::new(Sess(world.clone())),
        Arc::new(TurnsOwner(world.clone())),
        Arc::new(Reviews(world.clone())),
        Arc::new(Events(world.clone())),
        Arc::new(NoInbox),
        early,
    ));
    let closes = Arc::new(RecordedCloses::default());
    let starter = JobStarter::new(board.clone(), closes.clone(), Arc::new(Sess(world.clone())), Arc::new(Open), Arc::new(NoStarts), Arc::new(|| {}));
    let scenario = crate::flow_scenarios::rig(&json!({}), None);
    let views = JobViews::new(board.clone(), Arc::new(Reg(scenario.shared.clone())), Arc::new(NoWorkers), clock);
    let ended = Arc::new(tokio::sync::Notify::new());
    let job = {
        let (runner, ended) = (runner.clone(), ended.clone());
        let meta = JobMeta { session_id: Some("sess_w1".into()), tag: Some("scout".into()), ..JobMeta::default() };
        starter
            .start_job("send", meta, Default::default(), move |job, context| async move {
                let outcome = runner.run(send_plan(), Some(context), Some(job)).await;
                ended.notify_one();
                outcome.map(Some)
            })
            .expect("started")
    };
    async fn within(what: &'static str, wait: impl std::future::Future<Output = ()>) {
        mixdog_rt::time::timeout(std::time::Duration::from_secs(30), wait).await.unwrap_or_else(|_| panic!("{what}"));
    }
    within("the turn reaches its held wait", world.held.notified()).await;

    let card = views.card(job.task_id(), &Scope::default(), false).await.expect("the job's card");
    assert_eq!(card.view.status.as_deref(), Some("running"));
    assert_eq!(
        (card.view.worker_stage.as_deref(), card.view.last_progress.as_deref(), card.view.stage.as_deref()),
        (Some("opening"), Some("opening the worker session"), Some("opening")),
        "the card names the stage the turn waits in"
    );

    board.cancel(job.task_id(), "user cancelled", CancelNotice::Default);
    within("the cancelled job's work ends with the wait its cancellation ended", ended.notified()).await;
    assert_eq!(job.status().as_deref(), Some("cancelled"));
    let calls = lock(&world.calls).clone();
    assert!(calls.contains(&json!("release:cancelled")), "the turn's claim is released as cancelled: {calls:?}");
    assert!(calls.contains(&json!("unload:agent-turn-complete")), "{calls:?}");
    assert!(lock(&closes.turns).is_empty() && lock(&closes.calls).is_empty(), "no turn was submitted: nothing on the session is closed");
}

struct Events(Arc<World>);
impl SubagentEvents for Events {
    fn start(&self, _: &str, _: &str, _: &str) {
        self.0.log("emit:start");
    }
    fn stop(&self, _: &str, _: &str, _: &str, status: &str) {
        self.0.log(format!("emit:stop:{status}"));
    }
}

/// The review store ignores a completion that has no owner (beginAgentTurnReview hands none).
struct Review(Arc<World>, Mutex<bool>, String);
impl ReviewHandle for Review {
    fn complete(&self, patches: Vec<String>) {
        let mut done = lock(&self.1);
        if !*done {
            *done = true;
            // The store takes a completion only with a patch (a fresh store holds no review).
            if !self.2.is_empty() && !patches.is_empty() {
                self.0.log(json!(["reviewComplete", patches]));
            }
        }
    }
}
struct Reviews(Arc<World>);
impl TurnReviews for Reviews {
    fn begin(&self, owner: &str, session: &str, tag: &str, agent: &str) -> Box<dyn ReviewHandle> {
        self.0.log(json!(["reviewBegin", owner, session, { "tag": tag, "agent": agent }]));
        Box::new(Review(self.0.clone(), Mutex::new(false), owner.to_owned()))
    }
}

struct Owner(Arc<World>);
impl OwnerNotify for Owner {
    fn notify(&self, owner: &str, text: &str, meta: &Value) -> bool {
        lock(&self.0.notices).push(json!({ "session": owner, "text": text, "meta": meta }));
        true
    }
}

struct NoInbox;
impl WorkerInbox for NoInbox {
    fn enqueue_completion(&self, _: &str, _: &str, _: &Value) -> bool {
        false
    }
}

/// The route's side of a claim: a claim opens the observation (`claim`), and the row a claim
/// settles when no turn started records the status it was released with (`release:<status>`).
/// The owner of the worker's turns as Node's fake logs it: every claim, and the release of each.
struct TurnsOwner(Arc<World>);
impl TurnOwner for TurnsOwner {
    fn claim(&self, _: &str, _: Option<Arc<JobHandle>>) -> Claim {
        self.0.log("claim");
        let world = self.0.clone();
        Claim::custom("sub-1".into(), Box::new(move |status| world.log(format!("release:{}", status.word()))))
    }
    fn observe(&self, _: &str) -> bool {
        true
    }
}

fn identity(spawn: bool, agent: &str) -> Map<String, Value> {
    let mut value = json!({ "tag": "scout", "sessionId": "sess_w1", "agent": agent, "provider": "openai", "model": "gpt-x" });
    if spawn {
        value["preset"] = json!("worker-preset");
        value["effort"] = json!("high");
        value["fast"] = json!(false);
    }
    value.as_object().unwrap().clone()
}
