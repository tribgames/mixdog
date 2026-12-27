//! The configured route values and the settings announcement: Node's initial state holds `baseRouteState()` from its first read
//! (no frame announces it), and `setupChanged` counts each settings change the runtime announced (`notification-router.mjs`).

use std::sync::Arc;

use mixdog_app_protocol::v2::thread::ThreadRoute;
use mixdog_core_api::RunControl;
use mixdog_core_api::ids::TurnId;
use mixdog_core_ports::ports::threads::Section;
use serde_json::Value;
use serde_json::json;

use super::SessionDirectory;
use super::seams::RunOutcome;
use super::testing::Rig;
use super::testing::awaiting;
use super::testing::lock;
use super::tests::idle;
use super::tests::start_thread;
use super::tests::turn;
use crate::eventually_on;

fn newest(rig: &Rig, thread: &str, method: &str) -> Option<Value> {
    rig.feeds.frames(thread).into_iter().rev().find(|(_, name, _)| name == method).map(|(_, _, params)| params["value"].clone())
}

/// No picker reply drives an external control's UI: the actor must publish tuning as well as model changes.
#[tokio::test(start_paused = true)]
async fn model_and_effort_changes_reach_both_the_route_feed_and_thread_read() {
    use mixdog_core_api::ThreadHandle;
    use mixdog_core_ports::ports::threads::ThreadState;
    let rig = Rig::new();
    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    let handle = start_thread(&directory).await;
    let threads = super::thread_state::SessionThreads::new(directory.clone());
    handle.set_section(Section::Route(ThreadRoute { effort: Some("medium".into()), ..Default::default() })).await.unwrap();
    for (set, unset, model, effort) in [
        (json!({ "provider": "p", "model": "running", "effort": "low" }), vec![], "running", Some("low")),
        (json!({ "effort": "high", "effortAuto": false }), vec![], "running", Some("high")),
        (json!({ "pendingRoute": { "provider": "p", "model": "next", "effort": "ultra", "effectiveEffort": "high" } }), vec![], "next", Some("high")),
        (json!({ "model": "fallback", "effort": "low" }), vec![], "next", Some("high")),
        (json!({ "pendingRoute": { "provider": "p", "model": "next", "effort": null } }), vec![], "next", None),
        (json!({ "model": "next", "effort": null }), vec!["pendingRoute".into()], "next", None),
    ] {
        threads.patch_header(&handle.id, set.as_object().unwrap().clone(), unset).await.unwrap();
        // Drain a subsequent route section through the same actor, without publishing route values for the test.
        handle.set_section(Section::TurnEffort(Some("medium".into()))).await.unwrap();
        let read = handle.request(super::tests::request("thread/read", json!({ "threadId": handle.id }), "read")).await.unwrap();
        let mixdog_core_api::Reply::Value(read) = read else { panic!("thread/read must answer a value") };
        assert_eq!(read["state"]["route"]["model"], model);
        assert_eq!(read["state"]["route"]["effort"].as_str(), effort);
        let published = newest(&rig, handle.id.as_str(), "thread/route/updated").expect("route publication");
        assert_eq!(published["model"], model);
        assert_eq!(published["effort"].as_str(), effort);
    }
    directory.shutdown().await;
}

/// A quota hop moves the seated route only: the effort choice published for a pick held for the next turn is not the old
/// route's, and survives it, while the seated model shown is the destination's.
#[tokio::test(start_paused = true)]
async fn a_quota_hop_leaves_the_effort_choice_of_a_held_pick() {
    use mixdog_core_api::ThreadHandle;
    use mixdog_core_ports::ports::threads::ThreadState;
    let rig = Rig::new();
    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    let handle = start_thread(&directory).await;
    let threads = super::thread_state::SessionThreads::new(directory.clone());
    let (writer, thread) = (&threads, &handle.id);
    let patch = |set: Value| async move {
        writer.patch_header(thread, set.as_object().unwrap().clone(), Vec::new()).await.unwrap();
    };
    patch(json!({ "provider": "anthropic-oauth", "model": "claude-fable-5-2", "effort": "medium" })).await;
    patch(json!({ "pendingRoute": { "provider": "anthropic-oauth", "model": "claude-opus-5-5", "effort": "low" } })).await;
    handle
        .set_section(Section::Route(ThreadRoute {
            effort: Some("xhigh".into()),
            effort_options: Some(vec![json!({ "value": "xhigh" })]),
            ..Default::default()
        }))
        .await
        .unwrap();
    patch(json!({
        "provider": "openai-oauth", "model": "gpt-6.2-astra", "effort": "high",
        "routeFallbackIndex": 1,
        "routeFallbackFailures": [{ "provider": "anthropic-oauth", "model": "claude-fable-5-2", "kind": "quota_exhausted" }]
    }))
    .await;
    let read = handle.request(super::tests::request("thread/read", json!({ "threadId": handle.id }), "read")).await.unwrap();
    let mixdog_core_api::Reply::Value(read) = read else { panic!("thread/read must answer a value") };
    let route = &read["state"]["route"];
    assert_eq!((&route["sessionModel"], &route["model"]), (&json!("gpt-6.2-astra"), &json!("claude-opus-5-5")));
    assert_eq!(route["effort"], "xhigh");
    assert_eq!(route["effortOptions"], json!([{ "value": "xhigh" }]));
    directory.shutdown().await;
}

/// Speed, parameters, the selected window and the context choice of the seated route are published when they move, each followed
/// by the frame that carries it, and read back as the selected route holds them (`baseRouteState`: `runtime.fast`,
/// `runtime.modelParameters`, `runtime.contextPercent`); a held pick's own values show while it is held.
#[tokio::test(start_paused = true)]
async fn a_speed_parameters_or_context_change_on_the_seated_route_is_published() {
    use mixdog_core_api::ThreadHandle;
    use mixdog_core_ports::ports::threads::ThreadState;
    let rig = Rig::new();
    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    let handle = start_thread(&directory).await;
    let threads = super::thread_state::SessionThreads::new(directory.clone());
    let id = handle.id.as_str().to_owned();
    // The note's newest value, once a `thread/frame` follows it.
    let framed = |method: &str| {
        let frames = rig.feeds.frames(&id);
        let at = frames.iter().rposition(|(_, name, _)| name == method)?;
        frames[at + 1..].iter().any(|(_, name, _)| name == "thread/frame").then(|| frames[at].2["value"].clone())
    };
    let read = || async {
        let read = handle.request(super::tests::request("thread/read", json!({ "threadId": handle.id }), "read")).await.unwrap();
        let mixdog_core_api::Reply::Value(read) = read else { panic!("thread/read must answer a value") };
        read["state"].clone()
    };
    // The header write is answered once its record is released (its notes published); the frame timer then closes the frame.
    let (writer, thread) = (&threads, &handle.id);
    let patch = |set: Value| async move {
        writer.patch_header(thread, set.as_object().unwrap().clone(), Vec::new()).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    };
    patch(json!({ "provider": "p", "model": "seated" })).await;

    patch(json!({ "fast": true, "modelParameters": { "verbosity": "low" }, "selectedContextWindow": 400_000 })).await;
    let want = (json!(true), json!({ "verbosity": "low" }), json!(400_000));
    let shown = |route: &Value| (route["fast"].clone(), route["modelParameters"].clone(), route["selectedContextWindow"].clone());
    assert_eq!(framed("thread/route/updated").as_ref().map(shown), Some(want.clone()));
    assert_eq!(shown(&read().await["route"]), want);

    patch(json!({ "fast": false })).await;
    assert_eq!(framed("thread/route/updated").map(|route| route["fast"].clone()), Some(json!(false)));

    patch(json!({ "contextPercent": 50, "contextTokens": 200_000 })).await;
    let percent = |context: &Value| (context["contextPercent"].clone(), context["contextTokens"].clone());
    assert_eq!(framed("thread/context/updated").as_ref().map(percent), Some((json!(50.0), json!(200_000))));
    assert_eq!(percent(&read().await["context"]), (json!(50.0), json!(200_000)));

    // A held pick that states no percent shows the session's (`state.route?.contextPercent ?? state.session?.contextPercent`,
    // runtime-facade.mjs), while its exact window is its own alone: none (`state.route.contextTokens || null`).
    patch(json!({ "pendingRoute": { "provider": "p", "model": "next", "fast": true } })).await;
    assert_eq!(framed("thread/context/updated").as_ref().map(percent), Some((json!(50.0), Value::Null)));
    assert_eq!(percent(&read().await["context"]), (json!(50.0), Value::Null));

    // A pick held for the next turn is the selected route: its own speed and window show, not the seated route's.
    patch(json!({ "pendingRoute": { "provider": "p", "model": "next", "fast": true, "contextPercent": 30 } })).await;
    assert_eq!(framed("thread/context/updated").map(|context| context["contextPercent"].clone()), Some(json!(30.0)));
    let state = read().await;
    assert_eq!(
        (state["route"]["model"].clone(), state["route"]["fast"].clone(), state["route"]["modelParameters"].clone()),
        (json!("next"), json!(true), json!({}))
    );
    directory.shutdown().await;
}

/// The fields a route move writes as the phone's snapshot shows them (`desktopSessionState`): the route and the window figures
/// `setRoute` publishes (routes-write.mjs:133-142, context-state.mjs:100-142).
const MOVED: [&str; 8] = [
    "provider",
    "model",
    "contextWindow",
    "rawContextWindow",
    "effectiveContextWindowPercent",
    "displayContextWindow",
    "compactBoundaryTokens",
    "autoCompactTokenLimit",
];
/// The route fields of [`MOVED`]: what the move's header patch writes (the route Node resolved, `updateSessionRoute`).
const ROUTE_FIELDS: [&str; 5] = ["provider", "model", "contextWindow", "rawContextWindow", "effectiveContextWindowPercent"];

/// A route move: the [`MOVED`] fields the session showed before it and right after it, and the status its sync read (`None`: the
/// injected failure).
struct RecordedMove {
    model: String,
    read: Option<Value>,
    before: Value,
    after: Value,
}

/// The thread's [`MOVED`] fields.
fn shown(handle: &super::SessionHandle) -> Value {
    let state = serde_json::to_value(&handle.cell.view.load_full().state).expect("state");
    Value::Object(
        MOVED
            .iter()
            .map(|field| {
                let section = if ["provider", "model"].contains(field) { "route" } else { "context" };
                ((*field).to_owned(), state[section][*field].clone())
            })
            .collect(),
    )
}

/// The status whose display fields are `state`'s (what `syncContextDisplayFields` takes): the read of the move that seats a new
/// thread on a recorded state.
fn status_showing(state: &Value) -> Value {
    json!({ "contextWindow": state["displayContextWindow"], "compaction": { "boundaryTokens": state["compactBoundaryTokens"], "triggerTokens": state["autoCompactTokenLimit"] } })
}

/// A context gauge whose route-move reads wait until the test lets each through ([`GatedStatus::let_through`]) with its answer;
/// `passes` counts the status passes (`context_status`), which read nothing.
struct GatedStatus {
    gate: tokio::sync::Semaphore,
    answers: std::sync::Mutex<std::collections::VecDeque<Option<Value>>>,
    held: std::sync::atomic::AtomicUsize,
    most_held: std::sync::atomic::AtomicUsize,
    passes: std::sync::atomic::AtomicUsize,
    /// Told when a read comes to the gate: the read runs off the actor, so no step of the thread announces it.
    arrived: tokio::sync::Notify,
    /// Told on each status pass.
    passed: tokio::sync::Notify,
}

impl GatedStatus {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            gate: tokio::sync::Semaphore::new(0),
            answers: Default::default(),
            held: Default::default(),
            most_held: Default::default(),
            passes: Default::default(),
            arrived: Default::default(),
            passed: Default::default(),
        })
    }

    /// Lets the next read through with `answer` (`None`: the read fails).
    fn let_through(&self, answer: Option<Value>) {
        self.answers.lock().unwrap().push_back(answer);
        self.gate.add_permits(1);
    }

    fn held(&self) -> usize {
        self.held.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Waits until `count` route-move reads are held at the gate.
async fn held(handle: &super::SessionHandle, status: &GatedStatus, count: usize) {
    eventually_on!(&[&handle.cell.stepped, &status.arrived], || (status.held() == count).then_some(())).await;
}

/// `thread/header/patch` of a move to the route `state` shows (`updateSessionRoute`).
fn move_to<'a>(
    handle: &'a super::SessionHandle,
    state: &Value,
) -> impl std::future::Future<Output = Result<mixdog_core_api::Reply, mixdog_core_api::error::CoreError>> + 'a {
    let set: serde_json::Map<String, Value> = ROUTE_FIELDS.iter().map(|field| ((*field).to_owned(), state[*field].clone())).collect();
    let params = json!({ "threadId": handle.id, "set": set, "unset": [] });
    mixdog_core_api::ThreadHandle::request(
        handle,
        mixdog_core_api::CoreRequest {
            method: mixdog_core_api::ids::Method("thread/header/patch"),
            params,
            op: None,
            ctx: mixdog_core_api::call::CallContext::internal("test"),
        },
    )
}
#[async_trait::async_trait]
impl super::thread_context::ContextStatusHost for GatedStatus {
    async fn context_status(&self, _: Option<mixdog_core_api::ids::ThreadId>, _: Option<Value>) -> Result<Value, mixdog_core_api::error::CoreError> {
        self.passes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.passed.notify_waiters();
        Ok(Value::Null)
    }

    async fn context_status_for(
        &self,
        _: mixdog_core_api::ids::ThreadId,
        _: serde_json::Map<String, Value>,
    ) -> Result<Value, mixdog_core_api::error::CoreError> {
        let held = self.held.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        self.most_held.fetch_max(held, std::sync::atomic::Ordering::SeqCst);
        self.arrived.notify_waiters();
        awaiting(|| "the test to let the route move's status read through".to_owned(), self.gate.acquire()).await.expect("the gate stays open").forget();
        self.held.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        let answer = self.answers.lock().unwrap().pop_front().expect("an answer for each read let through");
        answer.ok_or_else(|| mixdog_core_api::error::CoreError::Internal { incident_id: "test-status-failed".into() })
    }
}
/// A rig whose thread runs on [`GatedStatus`], seated on the recorded `state` by a move whose read shows its figures, with the
/// load's status pass done.
async fn gated_thread(rig: &Rig, status: &Arc<GatedStatus>, state: &Value) -> (Arc<SessionDirectory>, Arc<super::SessionHandle>) {
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.context_status = status.clone();
    let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
    let handle = awaiting(|| "the thread to start".to_owned(), start_thread(&directory)).await;
    status.let_through(Some(status_showing(state)));
    awaiting(|| "the seating move to answer".to_owned(), move_to(&handle, state)).await.expect("seated");
    assert!(status.answers.lock().unwrap().is_empty(), "the seating move read its status");
    eventually_on!(&[&status.passed], || (status.passes.load(std::sync::atomic::Ordering::SeqCst) >= 1).then_some(())).await;
    assert_eq!(shown(&handle), *state, "the thread is seated on the recorded state");
    (directory, handle)
}

/// The [`MOVED`] fields of a thread on `model` of the 128000-token custom route, compacting at `trigger`.
fn route_state(model: &str, trigger: u64) -> Value {
    json!({
        "provider": "custom-fixture", "model": model, "contextWindow": 128_000, "rawContextWindow": 128_000,
        "effectiveContextWindowPercent": 100, "displayContextWindow": 128_000, "compactBoundaryTokens": 128_000,
        "autoCompactTokenLimit": trigger,
    })
}
/// Three route moves in a row (to the wider model and back, then to the wider one again with the status read failing); a move's sync
/// reads its status once (routes-write.mjs:142). The wider model's status names a trigger of its own, so a move that kept the old
/// model's trigger shows.
fn recorded_moves() -> Vec<RecordedMove> {
    const WIDE_TRIGGER: u64 = 100_000;
    let read = |trigger: u64| {
        Some(json!({ "contextWindow": 128_000, "compaction": { "boundaryTokens": 128_000, "triggerTokens": trigger, "autoCompactTokenLimit": null } }))
    };
    let (model, wide) = ("fixture-model", "fixture-wide");
    vec![
        RecordedMove { model: wide.to_owned(), read: read(WIDE_TRIGGER), before: route_state(model, 128_000), after: route_state(wide, WIDE_TRIGGER) },
        RecordedMove { model: model.to_owned(), read: read(128_000), before: route_state(wide, WIDE_TRIGGER), after: route_state(model, 128_000) },
        RecordedMove { model: wide.to_owned(), read: None, before: route_state(model, 128_000), after: route_state(wide, 128_000) },
    ]
}
/// `shown` is what the thread answered right after `recorded`, field by field.
fn assert_answers_as_node(shown: &Value, recorded: &RecordedMove, what: &str) {
    let differing: Vec<String> = MOVED
        .iter()
        .filter(|field| shown[**field] != recorded.after[**field])
        .map(|field| format!("{field}: core {} expected {}", shown[*field], recorded.after[*field]))
        .collect();
    assert!(differing.is_empty(), "{what}: {differing:#?}");
}
/// A route move whose status read is held leaves the thread serving: a `thread/read` is answered, a turn starts on the route the
/// thread holds and its cancel ends it, all before the move is written; the move then lands with its figures.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pending_route_move_leaves_the_thread_serving() {
    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.cancel.cancelled().await;
            RunOutcome::Interrupted
        })
    }));
    let recorded = recorded_moves().into_iter().find(|m| m.read.is_some()).expect("a read move");
    let status = GatedStatus::new();
    let (_directory, handle) = gated_thread(&rig, &status, &recorded.before).await;
    let switch = tokio::spawn({
        let (handle, after) = (handle.clone(), recorded.after.clone());
        async move { move_to(&handle, &after).await }
    });
    held(&handle, &status, 1).await;

    let read = mixdog_core_api::CoreRequest {
        method: mixdog_core_api::ids::Method("thread/read"),
        params: json!({ "threadId": handle.id }),
        op: None,
        ctx: mixdog_core_api::call::CallContext::internal("test"),
    };
    let answered = awaiting(|| "thread/read while the move is pending".to_owned(), mixdog_core_api::ThreadHandle::request(&*handle, read)).await;
    assert!(answered.is_ok(), "thread/read is answered while the move is pending");
    let started = awaiting(|| "the turn to start while the move is pending".to_owned(), turn(&handle, "go", "op-1")).await;
    eventually_on!(&[&handle.cell.stepped], || handle.cell.busy.load(std::sync::atomic::Ordering::SeqCst).then_some(())).await;
    assert_eq!(shown(&handle), recorded.before, "the turn starts on the route the thread holds");
    handle.interrupt(&TurnId::from(started["turnId"].as_str().expect("turn id")), None).expect("interrupt");
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(status.held(), 1, "the cancel was served while the read was held");
    assert!(!switch.is_finished(), "the move answers after its figures");

    status.let_through(recorded.read.clone());
    awaiting(|| "the move to answer".to_owned(), switch).await.expect("joined").expect("switched");
    assert_answers_as_node(&shown(&handle), &recorded, "the move");
}
/// Two route moves in a row (Node's recorded moves to the wider model and back) are written in order, one read at a time, and the
/// thread ends on the second as Node answered it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_route_moves_in_a_row_end_on_the_second_with_its_figures() {
    let moves: Vec<RecordedMove> = recorded_moves().into_iter().filter(|m| m.read.is_some()).collect();
    let (first_move, second_move) = (&moves[0], &moves[1]);
    assert_ne!(first_move.model, second_move.model, "two moves to two models");
    let rig = Rig::new();
    let status = GatedStatus::new();
    let (_directory, handle) = gated_thread(&rig, &status, &first_move.before).await;
    let first = tokio::spawn({
        let (handle, after) = (handle.clone(), first_move.after.clone());
        async move { move_to(&handle, &after).await }
    });
    held(&handle, &status, 1).await;
    let second = tokio::spawn({
        let (handle, after) = (handle.clone(), second_move.after.clone());
        async move { move_to(&handle, &after).await }
    });
    status.let_through(first_move.read.clone());
    awaiting(|| "the first move to answer".to_owned(), first).await.expect("joined").expect("first");
    // The second's read comes once the first is written: the thread shows the first's move while it is held.
    held(&handle, &status, 1).await;
    assert_answers_as_node(&shown(&handle), first_move, "the first move");
    status.let_through(second_move.read.clone());
    awaiting(|| "the second move to answer".to_owned(), second).await.expect("joined").expect("second");
    assert_eq!(status.most_held.load(std::sync::atomic::Ordering::SeqCst), 1, "one read at a time");
    assert_answers_as_node(&shown(&handle), second_move, "the second move");
}
