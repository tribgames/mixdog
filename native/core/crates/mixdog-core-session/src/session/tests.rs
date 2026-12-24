//! Session behavior over the test doubles of `testing`: one scripted run per test, durable
//! state observed through the acked view and the frames the thread feed published.

// Compiled into a test-support build too (its helpers serve mixdog-core-session-replays); its tests run only in the library's own test build.
#![cfg_attr(not(test), allow(dead_code, unused_imports))]

use crate::eventually_on;
use crate::session::route_session::RouteChange;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use mixdog_core_api::CoreError;
use mixdog_core_api::Reply;
use mixdog_core_api::RunControl;
use mixdog_core_api::ThreadDirectory;
use mixdog_core_api::ThreadHandle;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::domain::approval::ApprovalAsk;
use mixdog_core_api::domain::approval::ApprovalGate;
use mixdog_core_api::domain::approval::ApprovalKind;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::ItemId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::OpId;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::ids::TurnId;
use mixdog_core_api::mock::ServerRequestEvent;
use mixdog_core_api::thread::Decision;
use mixdog_protocol::ApprovalResolution;
use mixdog_protocol::ConnectionKind;
use mixdog_protocol::ThreadItem;
use mixdog_rt::CancellationToken;
use serde_json::Value;
use serde_json::json;

use super::ItemCommit;
use super::SessionDirectory;
use super::SessionHandle;
use super::SteerInput;
use super::run::DrainRequest;
use super::run::DrainStage;
use super::run::Priority;
use super::run::SteerMode;
use super::seams::RunOutcome;
use super::testing::Rig;
use super::testing::Script;
use super::testing::lock;

pub(crate) fn connection() -> CallContext {
    CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, CancellationToken::new())
}

/// A conversation for a session that has none: `inheritFrom` refuses a source with nothing to carry.
async fn give_conversation(handle: &SessionHandle) {
    let messages = json!([{ "role": "user", "content": "hello" }, { "role": "assistant", "content": "hi" }]);
    let append =
        CoreRequest { method: Method("thread/inheritedRows/append"), params: json!({ "messages": messages }), op: None, ctx: CallContext::internal("test") };
    handle.request(append).await.expect("the conversation is appended");
}

pub(crate) fn request(method: &'static str, params: Value, op: &str) -> CoreRequest {
    CoreRequest { method: Method(method), params, op: Some(OpId::from(op)), ctx: connection() }
}

#[tokio::test(start_paused = true)]
async fn a_fork_before_a_prompt_copies_only_what_precedes_it_and_leaves_the_source() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(Arc::new(rig.deps_parts(rig.store.clone())));
    let handle = start_thread(&directory).await;
    let messages = json!([
        { "role": "user", "content": "first" }, { "role": "assistant", "content": "one" },
        { "role": "user", "content": "second" }, { "role": "assistant", "content": "two" },
    ]);
    let append = CoreRequest { method: Method("thread/inheritedRows/append"), params: json!({ "messages": messages }), op: None, ctx: CallContext::internal("test") };
    handle.request(append).await.expect("the conversation is appended");
    let before = directory.model_context(&handle.id).read().await.expect("source rows");
    let second = &before.iter().find(|(_, body)| body["content"] == "second").expect("the second prompt").0;
    let params = json!({ "threadId": handle.id, "opId": "fork-at", "beforePosition": format!("h1:2:{}", second.as_str()) });
    let Reply::Value(value) = handle.request(request("thread/fork", params, "fork-at")).await.expect("thread/fork") else { panic!("thread/fork answers a value") };
    let heir = ThreadId::from(value["thread"]["id"].as_str().expect("heir id"));
    let text = |rows: Vec<(mixdog_core_api::ids::ItemId, Value)>| rows.into_iter().filter(|(_, body)| body["role"] != "system").map(|(_, body)| body["content"].clone()).collect::<Vec<_>>();
    assert_eq!(text(directory.model_context(&heir).read().await.expect("heir rows")), [json!("first"), json!("one")]);
    assert_eq!(directory.model_context(&handle.id).read().await.expect("source rows"), before);

    let first_reply = &before.iter().find(|(_, body)| body["content"] == "one").expect("the first reply").0;
    let params = json!({ "threadId": handle.id, "opId": "fork-through", "throughPosition": format!("h1:1:{}", first_reply.as_str()) });
    let Reply::Value(value) = handle.request(request("thread/fork", params, "fork-through")).await.expect("thread/fork") else { panic!("thread/fork answers a value") };
    let through = ThreadId::from(value["thread"]["id"].as_str().expect("heir id"));
    assert_eq!(text(directory.model_context(&through).read().await.expect("heir rows")), [json!("first"), json!("one")]);

    let gone = json!({ "threadId": handle.id, "opId": "fork-gone", "beforePosition": "h1:0:no-such-row" });
    assert!(handle.request(request("thread/fork", gone, "fork-gone")).await.is_err());
}

/// A conversation of more records than the durability lane holds (here a lane of 5 against 40 rows) is stored whole and in order, as
/// the heir of an inheritance is (`thread/inheritedRows/append`): the outbox hands records on as acks free the lane.
#[tokio::test(start_paused = true)]
async fn an_inherited_conversation_larger_than_the_lane_is_stored_whole_and_in_order() {
    let rig = Rig::new();
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.limits = super::SessionLimits { window_records: 2, reserve_records: 1, control_lane: 1, ..super::SessionLimits::default() };
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    let messages: Vec<Value> = (0..40).map(|n| json!({ "role": if n % 2 == 0 { "user" } else { "assistant" }, "content": format!("m{n}") })).collect();
    let append = CoreRequest {
        method: Method("thread/inheritedRows/append"),
        params: json!({ "messages": messages.clone() }),
        op: None,
        ctx: CallContext::internal("test"),
    };
    handle.request(append).await.expect("the whole conversation is stored");
    let stored: Vec<Value> = directory.model_context(&handle.id).read().await.expect("stored rows").into_iter().map(|(_, message)| message).collect();
    assert_eq!(stored, messages);
}

pub async fn start_thread(directory: &SessionDirectory) -> Arc<SessionHandle> {
    let reply = directory
        .request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": "/ws" }), "op-start"))
        .await
        .expect("thread/start");
    let Reply::Subscribe(subscribe) = reply else {
        panic!("thread/start subscribes");
    };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
    directory.handle(&id).expect("loaded")
}

/// A started thread over a fresh rig whose runs echo their prompt.
pub async fn echo_thread() -> (Rig, SessionDirectory, Arc<SessionHandle>) {
    let rig = Rig::new();
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    (rig, directory, handle)
}

/// The route a Node session always has (`createSessionRuntime` requires a provider and a model), which a quota
/// stop names (`turnFailureRecord`: `quota.provider` is the error's own or the route's) and `scheduleQuotaResumeEntry`
/// requires: a resume is queued only for a session that has one.
pub const ROUTE_PROVIDER: &str = "anthropic-oauth";
pub const ROUTE_MODEL: &str = "m";

/// [`start_thread`] on that route, set before any turn.
pub async fn start_routed_thread(directory: &SessionDirectory) -> Arc<SessionHandle> {
    let handle = start_thread(directory).await;
    let params = json!({ "threadId": handle.id, "set": { "provider": ROUTE_PROVIDER, "model": ROUTE_MODEL }, "unset": [] });
    handle.request(CoreRequest { method: Method("thread/header/patch"), params, op: None, ctx: CallContext::internal("test") }).await.expect("route");
    handle
}

pub async fn turn(handle: &SessionHandle, prompt: &str, op: &str) -> Value {
    let reply =
        handle.request(request("turn/start", json!({ "threadId": handle.id, "opId": op, "input": { "prompt": prompt } }), op)).await.expect("turn/start");
    let Reply::Value(value) = reply else {
        panic!("turn/start answers a value");
    };
    value
}

/// Each run answers its prompt with `re: <prompt>` and completes.
pub fn echo() -> Script {
    Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let text = match &run.input.prompt {
                mixdog_protocol::PromptContent::Text(text) => text.clone(),
                mixdog_protocol::PromptContent::Parts(_) => String::new(),
            };
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from(format!("a-{}", run.turn)),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({ "text": format!("re: {text}") }),
                    prompt: None,
                })
                .await
                .expect("commit");
            RunOutcome::Completed(Default::default())
        })
    })
}

/// `(role, text)` of the acked view's items.
pub fn rows(handle: &SessionHandle) -> Vec<(&'static str, String)> {
    handle
        .cell
        .view
        .load_full()
        .items
        .iter()
        .map(|item| match item.as_ref() {
            ThreadItem::UserMessage { content, .. } => ("user", serde_json::to_value(content).unwrap()[0]["text"].as_str().unwrap().to_owned()),
            ThreadItem::AgentMessage { text, .. } => ("assistant", serde_json::to_value(text).unwrap().as_str().unwrap().to_owned()),
            _ => ("other", String::new()),
        })
        .collect()
}

pub fn prompt_list(handle: &SessionHandle) -> Vec<String> {
    handle.cell.view.load_full().state.prompt_history_list.as_ref().map(|list| super::prompt_history::strings(list)).unwrap_or_default()
}

pub fn idle(handle: &SessionHandle) -> bool {
    handle.cell.run.load().is_none()
}

/// Idle with its last turn settled: the turn's end is stored. A fork or a person's clear reads the history only then; before it
/// they answer `history changed or has pending writes` (`history_revision`), which an empty `run` alone does not rule out.
pub fn settled_idle(handle: &SessionHandle) -> bool {
    use std::sync::atomic::Ordering::SeqCst;
    // Everything accepted is released too: a turn's terminal record waits for the units of what the turn stored.
    idle(handle) && !handle.cell.busy.load(SeqCst) && handle.cell.unacked.load(SeqCst) == 0 && handle.cell.recovered.load(SeqCst)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_rig_closes_and_joins_its_state_writer() {
    struct OnExit(Arc<std::sync::atomic::AtomicBool>);
    impl Drop for OnExit {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    let rig = Rig::new();
    let other = rig.state.clone();
    let exited = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = exited.clone();
    rig.state
        .write(move |_| {
            thread_local! {
                static GUARD: std::cell::RefCell<Option<OnExit>> = const { std::cell::RefCell::new(None) };
            }
            GUARD.with(|g| *g.borrow_mut() = Some(OnExit(flag)));
            Ok(())
        })
        .await
        .unwrap();
    assert!(!exited.load(std::sync::atomic::Ordering::SeqCst));
    drop(rig);
    assert!(exited.load(std::sync::atomic::Ordering::SeqCst), "Rig::drop must stop and join its state writer");
    assert!(matches!(other.write(|_| Ok(())).await, Err(mixdog_store::sqlite::DbError::Stopped)));
}

/// A session whose run let go of its call `c1`, which asked the person before the run ended and still waits on that ask.
pub struct AskedPastItsRun {
    pub handle: Arc<SessionHandle>,
    pub port: super::run::RunPort,
    /// The task that waits on the ask, and what the ask resolved to once it did.
    pub asking: tokio::task::AbortHandle,
    pub resolved: Arc<Mutex<Option<ApprovalResolution>>>,
    pub request: mixdog_core_api::server_request::PendingServerRequest,
}

pub async fn asked_past_its_run(rig: &Rig, directory: &SessionDirectory) -> AskedPastItsRun {
    let resolved: Arc<Mutex<Option<ApprovalResolution>>> = Arc::default();
    let held: Arc<Mutex<Option<(super::run::RunPort, tokio::task::AbortHandle)>>> = Arc::default();
    let shown = Arc::new(tokio::sync::Notify::new());
    let (seen, kept, run_may_end) = (resolved.clone(), held.clone(), shown.clone());
    rig.set_script(Arc::new(move |run| {
        let (seen, kept, run_may_end) = (seen.clone(), kept.clone(), run_may_end.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let ask = ApprovalAsk {
                kind: ApprovalKind::Tool,
                call_id: Some(mixdog_protocol::ToolCallId::from("c1")),
                tool: Some("shell".into()),
                action_kind: None,
                reason: None,
                payload: json!({ "kind": "shell", "tool": "shell", "request": { "target": "make" } }),
                remember: Vec::new(),
                expires_after: None,
            };
            let port = run.port.clone();
            port.let_go("c1").await;
            let asker = port.clone();
            let asking = tokio::spawn(async move {
                let resolution = asker.request(ask).await;
                *seen.lock().unwrap() = Some(resolution);
            });
            *kept.lock().unwrap() = Some((port, asking.abort_handle()));
            run_may_end.notified().await;
            RunOutcome::Completed(Default::default())
        })
    }));
    let handle = start_thread(directory).await;
    turn(&handle, "build", "op-1").await;
    let request = eventually_on!(&[&handle.cell.stepped], || {
        rig.sink.events().into_iter().find_map(|event| match event {
            ServerRequestEvent::Published(request) => Some(request),
            _ => None,
        })
    })
    .await;
    shown.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let (port, asking) = held.lock().unwrap().take().expect("the run's port");
    AskedPastItsRun { handle, port, asking, resolved, request }
}

/// A directory over the real store whose rows are the stored records' own (`RecordTranscript`) and whose feeds hold
/// positioned grants.
fn record_directory(rig: &Rig, store: Arc<dyn super::ThreadStore>) -> SessionDirectory {
    let mut deps = rig.deps_parts(store);
    deps.transcript = Arc::new(super::testing::RecordTranscript::new());
    deps.feeds = Arc::new(super::store::CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
    SessionDirectory::new(Arc::new(deps))
}

/// A visible row `iid` of `role` committed by a run.
fn visible_row(iid: &str, role: &str, body: Value) -> ItemCommit {
    ItemCommit { iid: ItemId::from(iid.to_owned()), role: Some(role.into()), model: true, visible: true, body, prompt: None }
}

/// The call `call` among `items`: whether it has a result, its done count and its status.
fn call_state(items: impl IntoIterator<Item = ThreadItem>, call: &str) -> Option<(bool, Option<u32>, Option<mixdog_protocol::ItemStatus>)> {
    items.into_iter().find_map(|item| match item {
        ThreadItem::ToolCall { run, meta, .. } if run.call_id.as_deref() == Some(call) => Some((run.result.is_some(), run.completed_count, meta.status)),
        _ => None,
    })
}

/// The call `call` in the stored units a positioned snapshot of `handle` carries now.
fn tail_call(handle: &SessionHandle, call: &str) -> Option<(bool, Option<u32>, Option<mixdog_protocol::ItemStatus>)> {
    call_state(handle.cell.view.load_full().tail.units.iter().flat_map(|unit| unit.items.iter().map(|item| (**item).clone())), call)
}

/// The call `call` in wire units (`[{position, items}]`).
fn units_call(units: &Value, call: &str) -> Option<(bool, Option<u32>, Option<mixdog_protocol::ItemStatus>)> {
    let items = units.as_array().into_iter().flatten().flat_map(|unit| unit["items"].as_array().cloned().unwrap_or_default());
    call_state(items.map(|item| serde_json::from_value::<ThreadItem>(item).expect("an item")), call)
}

/// The call of a stored record whose turn stores its end as `end`: with no record that answers it, it reads ended and
/// not answered (interrupted, with no time it completed at), never completed; the record that stores its result
/// completes it.
async fn a_stored_call_with_no_result_reads_not_answered(end: Option<mixdog_store::schema::record::TurnEndForm>) {
    let record = |iid: &str, body: Value| {
        let stored = json!({ "iid": iid, "turn": "t1", "form": "message", "model": true, "visible": true, "refs": [], "body": { "inline": {} } });
        let mut record: mixdog_store::schema::record::ItemRecord = serde_json::from_value(stored).expect("record shape");
        record.body = mixdog_store::schema::blob::Slot::Inline(body);
        record
    };
    let call = json!({ "id": "c1", "name": "shell", "arguments": { "command": "ls" } });
    let asked = json!({ "role": "assistant", "content": "", "toolCalls": [call], "meta": { "transcript": { "at": 1000 } } });
    let answer = json!({ "role": "tool", "toolCallId": "c1", "content": "a.txt" });
    let (asked, answer) = (record("a1", asked), record("t1", answer));
    let transcript = super::testing::RecordTranscript::new();
    let (shown, answered) = mixdog_rt::LaneToken::submit(mixdog_rt::testing::tokens().cpu_interactive, &CancellationToken::new(), move |lane| {
        use super::seams::Transcript as _;
        (transcript.items_as(lane, &asked, end), transcript.items_as(lane, &answer, end))
    })
    .expect("lane")
    .await
    .expect("job ran");
    let stored = shown
        .into_iter()
        .find_map(|shown| match shown {
            super::seams::Shown::Item(item @ ThreadItem::ToolCall { .. }) => Some(item),
            _ => None,
        })
        .expect("the call's row");
    let ThreadItem::ToolCall { run, .. } = &stored else { unreachable!() };
    assert_eq!(run.completed_at, None, "it completed at no time");
    assert_eq!(call_state([stored.clone()], "c1"), Some((false, Some(1), Some(mixdog_protocol::ItemStatus::Interrupted))));

    let update = answered
        .into_iter()
        .find_map(|shown| match shown {
            super::seams::Shown::Update(update) => Some(update),
            super::seams::Shown::Item(_) => None,
        })
        .expect("the result's update");
    let answered = super::seams::merge_update(&stored, &update);
    assert_eq!(call_state([answered], "c1"), Some((true, Some(1), Some(mixdog_protocol::ItemStatus::Completed))));
}

/// The call `call` in the unit a `thread/transcript/changed` frame carries.
fn frame_call(frame: &Value, call: &str) -> Option<(bool, Option<u32>, Option<mixdog_protocol::ItemStatus>)> {
    units_call(&json!([frame["params"]["change"]["unit"]]), call)
}

/// A subscriber attaches (the counting `FeedSource::attach` does around the feed).
fn subscribe(handle: &SessionHandle) {
    assert!(handle.cell.subscribing());
    handle.cell.subscribed(true);
}

struct StoredPrompt {
    _first: SessionDirectory,
    _second: SessionDirectory,
    handle: Arc<SessionHandle>,
    paste: String,
    image: String,
}

#[allow(clippy::disallowed_methods, reason = "test setup: the blobs are written directly")]
async fn stored_prompt_with_attachments(rig: &Rig) -> StoredPrompt {
    use sha2::Digest;

    let deps = Arc::new(rig.deps_parts(rig.store.clone()));
    let root = rig._data.path().to_path_buf();
    let first = SessionDirectory::new(deps.clone());
    let id = start_thread(&first).await.id.clone();
    let blob = |bytes: &[u8]| {
        let reference = format!("{:x}", sha2::Sha256::digest(bytes));
        let dir = root.join(mixdog_store::schema::blob::BLOB_DIR).join(&reference[..2]);
        std::fs::create_dir_all(&dir).expect("blob dir");
        std::fs::write(dir.join(&reference), bytes).expect("blob");
        reference
    };
    let (paste, image, pdf) = (blob(b"pasted body"), blob(&[1, 2, 3]), blob(b"%PDF-1.7"));
    let gone = "e".repeat(64);
    let content = json!([
        { "type": "text", "text": "see [Pasted text #1 +1 lines] [Image #2] [Image #3]" },
        { "type": "text", "textKind": "paste", "attachmentRef": paste, "sizeBytes": 11 },
        { "type": "image", "attachmentRef": image, "sizeBytes": 3, "mimeType": "image/png" },
        { "type": "image", "attachmentRef": gone, "sizeBytes": 4, "mimeType": "image/png" },
        { "type": "file", "attachmentRef": pdf, "mimeType": "application/pdf", "filename": "r.pdf" },
    ]);
    let record: mixdog_store::schema::record::ItemRecord = serde_json::from_value(json!({
        "iid": "u1", "role": "user", "form": "message", "model": true, "visible": true, "refs": [],
        "prompt": { "inline": "see [Pasted text #1 +1 lines] [Image #2] [Image #3]" },
        "body": { "inline": { "role": "user", "content": content } },
    }))
    .expect("an item record");
    rig.store.seed(&id, vec![mixdog_store::schema::record::Record::Item(record)]);

    let second = SessionDirectory::new(deps);
    let handle = second.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    StoredPrompt { _first: first, _second: second, handle, paste, image }
}

fn log_ids(rig: &Rig) -> std::collections::BTreeSet<String> {
    rig.store.log_ids().iter().map(|id| id.as_str().to_owned()).collect()
}

fn compact_event(before_tokens: u64, after_tokens: u64) -> mixdog_agent::env::CompactEvent {
    mixdog_agent::env::CompactEvent {
        dropped_count: 3,
        dropped: None,
        trigger: mixdog_agent::env::CompactTrigger::Auto,
        status: mixdog_agent::env::CompactStatus::Compacted,
        before_tokens,
        duration_ms: 110,
        after_tokens,
        before_messages: 4,
        after_messages: 1,
        pressure_tokens: before_tokens,
        trigger_tokens: 500_000,
        boundary_tokens: 500_000,
        target_budget_tokens: 40_000,
    }
}

fn compaction_record(iid: &str, at: i64, size: usize) -> super::run::Compaction {
    let summary = json!({ "role": "user", "content": format!("[summary] {iid}{}", "x".repeat(size)) });
    super::run::Compaction { replacement: vec![(ItemId::from(iid.to_owned()), summary)], at, dropped_count: 3, dropped: None }
}

fn compaction_rows(handle: &SessionHandle) -> Vec<(i64, Option<String>)> {
    handle
        .cell
        .view
        .load_full()
        .items
        .iter()
        .filter(|item| {
            matches!(item.as_ref(), ThreadItem::ContextCompaction { .. })
                || super::view::meta(item).label.as_deref().is_some_and(|label| label.starts_with("Compact"))
        })
        .map(|item| (super::view::meta(item).at.unwrap_or_default(), super::view::meta(item).detail.clone()))
        .collect()
}

/// A control `thread/start`: the started thread's id.
async fn start_control(directory: &SessionDirectory, op: &str) -> Result<ThreadId, CoreError> {
    match directory.request(request("thread/start", json!({ "opId": op, "kind": "control" }), op)).await? {
        Reply::Subscribe(started) => Ok(ThreadId::from(started.result["thread"]["id"].as_str().expect("thread id"))),
        Reply::Value(_) => panic!("thread/start subscribes"),
    }
}

/// Where a step waits: it tells `.0` it arrived, then waits for `.1`.
type Gate = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

fn gate() -> Gate {
    (Arc::default(), Arc::default())
}

async fn pass(gate: &Option<Gate>) {
    if let Some((arrived, go)) = gate {
        arrived.notify_one();
        go.notified().await;
    }
}

/// The new thread's route, whose control resolution and seat wait at the gates a test sets.
#[derive(Default)]
struct GatedRoute {
    resolving: Option<Gate>,
    seating: Option<Gate>,
}

#[async_trait::async_trait]
impl super::NewThreadRoute for GatedRoute {
    async fn adopt(&self, _: &ThreadId, _: Option<&serde_json::Map<String, Value>>) -> Result<serde_json::Map<String, Value>, String> {
        Ok(serde_json::Map::new())
    }
    async fn adopt_control(&self, _: &ThreadId) -> Result<serde_json::Map<String, Value>, String> {
        pass(&self.resolving).await;
        Ok(serde_json::Map::new())
    }
    async fn seat(&self, _: &ThreadId) -> Result<(), String> {
        pass(&self.seating).await;
        Ok(())
    }
}

fn gated_directory(rig: &Rig, route: GatedRoute) -> Arc<SessionDirectory> {
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.new_route = Arc::new(route);
    Arc::new(SessionDirectory::new(Arc::new(deps)))
}

/// The last subscriber of a settled thread leaves and its idle delay passes (`Inbox::IdleDue` stands for it, so a test on the
/// real clock does not wait it out): the thread unloads, as Node releases a session `idle and unwatched`.
pub async fn left_idle(handle: &SessionHandle) {
    eventually_on!(&[&handle.cell.stepped], || (!handle.turn_busy()).then_some(())).await;
    handle.cell.unsubscribed();
    // The leave is taken before the deadline: on a multi-threaded runtime a step already polling could take the inbox first.
    caught_up(handle).await;
    // A deadline that finds a Goal continuation decision on its way (a reopened thread's open asks for one) keeps the thread.
    eventually_on!(&[&handle.cell.stepped], || (!handle.cell.goal_pending.load(std::sync::atomic::Ordering::SeqCst)).then_some(())).await;
    handle.inbox.send(super::actor::Inbox::IdleDue).await.expect("the actor takes the inbox");
}

/// The types of a unit's rows, in order.
fn unit_kinds(unit: &Value) -> Vec<String> {
    unit["items"].as_array().into_iter().flatten().map(|item| item["type"].as_str().unwrap_or_default().to_owned()).collect()
}

/// What a positioned client holds of the transcript, folded from the frames of its lane in the order they were sent.
#[derive(Default)]
struct HeldWindow {
    version: u64,
    follows: bool,
    /// Each range's units by ordinal.
    ranges: std::collections::BTreeMap<String, std::collections::BTreeMap<u64, Value>>,
    /// The positions sent as new to the tail, in the order they were sent.
    inserted: Vec<String>,
    /// The rows sent beside the units: a snapshot's `items`, then each `item/completed`.
    loose: Vec<Value>,
    /// The runtime as last told.
    runtime: Value,
}

impl HeldWindow {
    fn ordinal(unit: &Value) -> u64 {
        unit["ordinal"].as_u64().unwrap_or_else(|| panic!("a unit states its ordinal: {unit}"))
    }

    fn apply(&mut self, frame: &Value) {
        let params = &frame["params"];
        match frame["method"].as_str().unwrap_or_default() {
            "thread/snapshot" => {
                self.ranges.clear();
                self.loose = params["items"].as_array().cloned().unwrap_or_default();
                self.runtime = params["state"]["runtime"].clone();
                self.granted(&params["window"]);
            }
            "thread/window/changed" => self.granted(params),
            "thread/runtime/updated" => self.runtime = params["value"].clone(),
            "item/completed" => self.loose.push(params["item"].clone()),
            "thread/transcript/changed" => {
                let change = &params["change"];
                match change["op"].as_str() {
                    Some("insert") => {
                        self.inserted.push(change["unit"]["position"].as_str().unwrap_or_default().to_owned());
                        self.ranges.entry("tail".to_owned()).or_default().insert(Self::ordinal(&change["unit"]), change["unit"].clone());
                    }
                    Some("replace") => {
                        let at = Self::ordinal(&change["unit"]);
                        for range in self.ranges.values_mut() {
                            if let Some(held) = range.get_mut(&at) {
                                *held = change["unit"].clone();
                            }
                        }
                    }
                    Some("remove") => {
                        for range in self.ranges.values_mut() {
                            range.retain(|_, unit| unit["position"] != change["position"]);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// A grant as a snapshot's window or `thread/window/changed` states it: the ranges it lists are the ones held, and
    /// the units it carries are the whole of the ranges it carries them for.
    fn granted(&mut self, window: &Value) {
        self.version = window["windowVersion"].as_u64().expect("a window version");
        self.follows = window["followTail"] == true;
        let listed: Vec<String> = window["ranges"].as_array().into_iter().flatten().filter_map(|range| range["id"].as_str()).map(str::to_owned).collect();
        self.ranges.retain(|id, _| listed.contains(id));
        for added in window["added"].as_array().into_iter().flatten() {
            let range = self.ranges.entry(added["range"].as_str().unwrap_or_default().to_owned()).or_default();
            range.clear();
            for unit in added["units"].as_array().into_iter().flatten() {
                range.insert(Self::ordinal(unit), unit.clone());
            }
        }
    }

    /// Every unit held, by ordinal.
    fn units(&self) -> Vec<&Value> {
        let all: std::collections::BTreeMap<u64, &Value> =
            self.ranges.values().flat_map(|range| range.iter().map(|(ordinal, unit)| (*ordinal, unit))).collect();
        all.into_values().collect()
    }

    /// The rows of type `kind` held for the turn `turn`, in a unit or beside them.
    fn rows_of(&self, kind: &str, turn: &str) -> Vec<Value> {
        let units = self.units();
        let in_units = units.iter().flat_map(|unit| unit["items"].as_array().into_iter().flatten());
        in_units.chain(self.loose.iter()).filter(|item| item["type"] == kind && item["meta"]["turnId"] == turn).cloned().collect()
    }

    /// How what is held differs from the log `log` (its units, oldest first): `None` when each range holds exactly the
    /// log's occurrences between its first and its last, in the log's order and with the log's payload, and a followed
    /// tail reaches the newest of them.
    fn differs_from(&self, log: &[Value]) -> Option<String> {
        for (id, range) in &self.ranges {
            let (Some(first), Some(last)) = (range.keys().next(), range.keys().next_back()) else { continue };
            let expected: Vec<&Value> = log.iter().filter(|unit| (*first..=*last).contains(&Self::ordinal(unit))).collect();
            let got: Vec<&Value> = range.values().collect();
            if got != expected {
                let positions = |units: &[&Value]| units.iter().map(|unit| unit["position"].to_string()).collect::<Vec<_>>().join(", ");
                let differing =
                    got.iter().zip(&expected).find(|(got, expected)| got != expected).map(|(got, expected)| format!("\nheld {got}\nlog  {expected}"));
                return Some(format!(
                    "the range `{id}` holds [{}] where the log has [{}]{}",
                    positions(&got),
                    positions(&expected),
                    differing.unwrap_or_default()
                ));
            }
        }
        let newest = log.last().map(Self::ordinal);
        let reached = self.ranges.get("tail").and_then(|tail| tail.keys().next_back().copied());
        if self.follows && newest != reached {
            return Some(format!("the followed tail reaches {reached:?} where the log's newest occurrence is {newest:?}"));
        }
        None
    }
}

/// The transcript's occurrences as the committed log reads now, oldest first: the units a page of the whole of it holds.
async fn log_units(handle: &SessionHandle) -> Vec<Value> {
    let deps = &handle.deps;
    let ctl = super::read_trace::ReadCtl::untraced(CancellationToken::new());
    let read = super::reads::transcript_units(&deps.store, &deps.transcript, deps.lanes, &handle.id, super::seams::PageAt::Newest, 4096, &ctl);
    let page = read.await.expect("the log is read").expect("the store places its pages");
    assert!(page.reaches_start && page.reaches_end, "the page is the whole log");
    page.units.into_iter().map(|unit| serde_json::to_value(unit.wire()).expect("a unit is JSON")).collect()
}

/// A publication fence: every record accepted so far is stored, and the client's lane has been sent what that made of
/// its window. What it holds then is the log's own ([`HeldWindow::differs_from`]), and no row of a record reached it
/// beside its unit. The log's units at the fence.
async fn at_fence(handle: &SessionHandle, conn: &mixdog_core_api::mock::MockConnection, held: &mut HeldWindow, fence: &str) -> Vec<Value> {
    use std::sync::atomic::Ordering::SeqCst;
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    let mut frames = conn.drain_text();
    let log = loop {
        for frame in lane_frames(&frames) {
            held.apply(&frame);
        }
        let log = log_units(handle).await;
        let Some(difference) = held.differs_from(&log) else { break log };
        // What the lane is still owed arrives as a frame: the wait is for it, and its bound only ends a fence never reached.
        let next = mixdog_rt::time::timeout(Duration::from_secs(30), conn.drain_text_until(|frames| !frames.is_empty())).await;
        frames = next.unwrap_or_else(|_| panic!("at the fence `{fence}`: {difference}"));
    };
    let recorded: Vec<&Value> = held.loose.iter().filter(|item| item["meta"]["ext"].get("historyPosition").is_some()).collect();
    assert!(recorded.is_empty(), "at the fence `{fence}`: rows of a record were sent beside its unit: {recorded:?}");
    log
}

/// A subscription of `id` in the positioned projection with everything its lane was sent folded: its connection and
/// what it holds.
async fn positioned_window(
    directory: &SessionDirectory,
    id: &ThreadId,
    connection: u64,
    name: &'static str,
) -> (mixdog_core_api::mock::MockConnection, HeldWindow) {
    let conn = subscribed(directory, id, connection, name, true).await;
    let mut held = HeldWindow::default();
    for frame in lane_frames(&conn.drain_text_until(|frames| frames.iter().any(|frame| frame.contains("thread/snapshot"))).await) {
        held.apply(&frame);
    }
    (conn, held)
}

/// A connection subscribed to `id`: in the positioned projection, or as an ordered subscriber of its last items.
async fn subscribed(
    directory: &SessionDirectory,
    id: &ThreadId,
    connection: u64,
    name: &'static str,
    positioned: bool,
) -> mixdog_core_api::mock::MockConnection {
    let conn = mixdog_core_api::mock::MockConnection::new(mixdog_core_api::ids::ConnectionId(connection), mixdog_core_api::mock::MockLimits::default());
    let mut params = json!({ "threadId": id, "window": { "lastItems": 32 } });
    if positioned {
        params["positionedWindow"] = json!(true);
    }
    let handle = directory.open_handle(id, &CallContext::internal("test")).await.expect("open");
    let Reply::Subscribe(reply) = handle.request(request("thread/resume", params, name)).await.expect("thread/resume") else {
        panic!("thread/resume subscribes");
    };
    let sub = mixdog_core_api::ids::SubscriptionId::from(name);
    let attached = mixdog_core_api::feed::subscribe(&reply.feed, sub, reply.window, reply.resume_from, &conn).expect("attach");
    mixdog_core_api::sink::ConnectionSink::send_control_release(&conn, bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
    conn
}

/// `thread/window/set` for the window `held` of the subscription `sub`, with everything its lane was sent up to the
/// answer folded.
async fn demand(handle: &SessionHandle, conn: &mixdog_core_api::mock::MockConnection, sub: &str, held: &mut HeldWindow, request_id: &'static str, want: Value) {
    let (frames, _) = window_set(handle, conn, sub, held.version, request_id, want).await;
    for frame in &frames {
        held.apply(frame);
    }
}

/// Where a scripted run stops until the test lets it go on.
#[derive(Clone)]
struct Steps {
    reached: tokio::sync::mpsc::UnboundedSender<()>,
    go: Arc<tokio::sync::Semaphore>,
}

impl Steps {
    async fn pause(&self) {
        let _ = self.reached.send(());
        self.go.acquire().await.expect("the test is running").forget();
    }
}

fn said(iid: String, role: &str, body: Value) -> ItemCommit {
    ItemCommit { iid: ItemId::from(iid), role: Some(role.into()), model: true, visible: true, body, prompt: None }
}

/// A run that does what its prompt says, word by word: `say` commits a reply, `call` a tool call and its result,
/// `compact` a compaction, `pause` stops until the test resumes it; `refuse` ends the turn in a refusal, `fail` in a
/// failure, `nothing` with no result (a turn that did nothing is marked with no end). Any other word is skipped.
fn worded(steps: Steps) -> Script {
    let counter = Arc::new(std::sync::atomic::AtomicU64::new(0));
    Arc::new(move |run| {
        let (steps, counter) = (steps.clone(), counter.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let text = match &run.input.prompt {
                mixdog_protocol::PromptContent::Text(text) => text.clone(),
                mixdog_protocol::PromptContent::Parts(_) => String::new(),
            };
            let mut result = mixdog_agent::agent_tool::flow::seams::TurnResult { content: "ok".into(), ..Default::default() };
            let mut failed = false;
            let mut segments: Vec<(String, String)> = Vec::new();
            for word in text.split_whitespace() {
                let k = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                match word {
                    // One response's text in parts, each final when the tool call after it starts; `reply` commits the
                    // response as the one message it is, under its first part's id, its row naming the parts, with a
                    // call after each part and the calls' results. A `coded` part holds [`MARKED_CODE`]; `reworded` commits it
                    // with a text its parts are not.
                    "seg" | "coded" => {
                        let part = if word == "coded" { format!("part {k}: {MARKED_CODE}. ") } else { format!("part {k}. ") };
                        let id = ItemId::from(format!("seg{k}"));
                        let item = ThreadItem::AgentMessage {
                            id: id.clone(),
                            text: mixdog_protocol::MaybeBlob::Inline(String::new()),
                            imported_tool_runs: Vec::new(),
                            meta: Default::default(),
                        };
                        run.port.item_started(item).await.expect("a part begins");
                        run.port.delta(id.clone(), part.clone()).await.expect("its text");
                        run.port.text_settled(id.clone()).await.expect("the call after it starts");
                        segments.push((id.as_str().to_owned(), part));
                    }
                    "reply" | "reworded" => {
                        let parts = std::mem::take(&mut segments);
                        let content: String = if word == "reworded" { "other words".into() } else { parts.iter().map(|(_, part)| part.as_str()).collect() };
                        let calls: Vec<Value> = (0..parts.len()).map(|n| json!({ "id": format!("c{k}-{n}"), "name": "read", "arguments": {} })).collect();
                        let named: Vec<Value> = parts.iter().enumerate().map(|(n, (id, part))| json!({ "id": id, "len": part.len(), "after": n })).collect();
                        let body = json!({ "role": "assistant", "content": content, "toolCalls": calls, "meta": { "segments": named } });
                        run.port.commit_item(said(parts[0].0.clone(), "assistant", body)).await.expect("the response");
                        for n in 0..parts.len() {
                            let result = json!({ "role": "tool", "toolCallId": format!("c{k}-{n}"), "content": "read" });
                            run.port.commit_item(said(format!("res{k}-{n}"), "tool", result)).await.expect("a result");
                        }
                    }
                    "say" => {
                        run.port.commit_item(said(format!("say{k}"), "assistant", json!({ "text": format!("said {k}") }))).await.expect("a reply");
                    }
                    "call" => {
                        // The roles are the bodies' too: the store finds a call's result by its message's own.
                        let call = json!({ "role": "assistant", "text": "", "toolCalls": [{ "id": format!("c{k}"), "name": "read", "arguments": {} }] });
                        run.port.commit_item(said(format!("call{k}"), "assistant", call)).await.expect("a call");
                        let result = json!({ "role": "tool", "toolCallId": format!("c{k}"), "text": "read" });
                        run.port.commit_item(said(format!("res{k}"), "tool", result)).await.expect("its result");
                    }
                    "compact" => {
                        run.port.compacted(compaction_record(&format!("sum{k}"), 7_000 + k as i64, 0)).await.expect("compacted");
                    }
                    // The stages around a compaction pass: it begins, and the next request follows it.
                    "squeeze" => run.port.stage("compacting".to_owned(), None).await.expect("a stage"),
                    "request" => run.port.stage("requesting".to_owned(), None).await.expect("a stage"),
                    // A finished thought, a compaction pass that changed nothing, and a reply streamed and never committed.
                    "think" => run.port.reasoning_completed(ItemId::from(format!("think{k}")), format!("thought {k}")).await.expect("a thought"),
                    "check" => {
                        let event = mixdog_agent::env::CompactEvent { status: mixdog_agent::env::CompactStatus::NoChange, ..compact_event(1_000, 1_000) };
                        run.port.compact_event(event).await.expect("a pass that changed nothing");
                    }
                    "stream" => {
                        let item = ThreadItem::AgentMessage {
                            id: ItemId::from(format!("live{k}")),
                            text: mixdog_protocol::MaybeBlob::Inline(String::new()),
                            imported_tool_runs: Vec::new(),
                            meta: Default::default(),
                        };
                        run.port.item_started(item).await.expect("a reply begins");
                        run.port.delta(ItemId::from(format!("live{k}")), format!("streamed {k}")).await.expect("its text");
                    }
                    // A turn stopped where it waits ends interrupted.
                    "pause" => tokio::select! {
                        () = run.cancel.cancelled() => return RunOutcome::Interrupted,
                        () = steps.pause() => {}
                    },
                    "refuse" => result.termination = Some(mixdog_agent::response::Termination::Refusal),
                    "nothing" => result.content = String::new(),
                    "fail" => failed = true,
                    _ => {}
                }
            }
            if failed {
                return RunOutcome::Failed(mixdog_protocol::TurnError { message: "the run broke".into(), data: json!({}), provider_error: None });
            }
            RunOutcome::Completed(Box::new(result))
        })
    })
}

/// A thread on the real store whose runs are [`worded`], served by the core's feeds.
struct Fenced {
    _data: tempfile::TempDir,
    rig: Rig,
    store: Arc<dyn super::ThreadStore>,
    directory: SessionDirectory,
    handle: Arc<SessionHandle>,
    steps: Steps,
    reached: tokio::sync::mpsc::UnboundedReceiver<()>,
    ops: u32,
}

impl Fenced {
    async fn new() -> Self {
        Self::over(|store| store).await
    }

    /// [`Self::new`] over the store `wrap` makes of the real one.
    async fn over(wrap: impl FnOnce(Arc<dyn super::ThreadStore>) -> Arc<dyn super::ThreadStore>) -> Self {
        Self::built(wrap, positioned_directory).await
    }

    /// [`Self::new`] with the rows the stored records' own transcript shows, as the daemon shows a commit.
    async fn recorded() -> Self {
        Self::built(|store| store, record_directory).await
    }

    async fn built(
        wrap: impl FnOnce(Arc<dyn super::ThreadStore>) -> Arc<dyn super::ThreadStore>,
        directory: fn(&Rig, Arc<dyn super::ThreadStore>) -> SessionDirectory,
    ) -> Self {
        let data = tempfile::tempdir().expect("data dir");
        let store = wrap(real_store(data.path()).await);
        let rig = Rig::new();
        let (reached_tx, reached) = tokio::sync::mpsc::unbounded_channel();
        let steps = Steps { reached: reached_tx, go: Arc::new(tokio::sync::Semaphore::new(0)) };
        rig.set_script(worded(steps.clone()));
        let directory = directory(&rig, store.clone());
        let handle = start_routed_thread(&directory).await;
        Self { _data: data, rig, store, directory, handle, steps, reached, ops: 0 }
    }

    /// Starts a turn on `prompt`: its id.
    async fn start(&mut self, prompt: &str) -> String {
        self.ops += 1;
        let started = turn(&self.handle, prompt, &format!("op-{}", self.ops)).await;
        started["turnId"].as_str().unwrap_or_else(|| panic!("the turn started: {started}")).to_owned()
    }

    /// Waits for the running turn to reach its next `pause`.
    async fn paused(&mut self) {
        let reached = mixdog_rt::time::timeout(Duration::from_secs(30), self.reached.recv()).await;
        assert!(matches!(reached, Ok(Some(()))), "the run reaches its pause");
    }

    fn resume(&self) {
        self.steps.go.add_permits(1);
    }

    async fn idle(&self) {
        eventually_on!(&[&self.handle.cell.stepped], || settled_idle(&self.handle).then_some(())).await;
    }

    /// A turn on `prompt` run to its end, pauses and all: its id.
    async fn ran(&mut self, prompt: &str) -> String {
        let pauses = prompt.split_whitespace().filter(|word| *word == "pause").count();
        let turn = self.start(prompt).await;
        for _ in 0..pauses {
            self.paused().await;
            self.resume();
        }
        self.idle().await;
        turn
    }

    /// A compaction between turns, committed as a manual one is.
    async fn compact_between_turns(&self, at: i64) {
        let id = &self.handle.id;
        let snapshot: Vec<ItemId> = self.directory.model_context(id).read().await.expect("context").into_iter().map(|(iid, _)| iid).collect();
        self.directory.commit_compaction(id, snapshot, compaction_record(&format!("manual{at}"), at, 0), None).await.expect("a compaction between turns");
    }
}

/// The types of the rows of `units`, in order.
fn kinds_of(units: &[Value]) -> Vec<String> {
    units.iter().flat_map(unit_kinds).collect()
}

fn positions_of(units: &[Value]) -> Vec<String> {
    units.iter().map(|unit| unit["position"].as_str().unwrap_or_default().to_owned()).collect()
}

/// The types of the rows the whole-transcript view shows, in order.
fn view_kinds(handle: &SessionHandle) -> Vec<String> {
    let items = handle.cell.view.load_full().items.clone();
    items.iter().map(|item| serde_json::to_value(item.as_ref()).expect("an item is JSON")["type"].as_str().unwrap_or_default().to_owned()).collect()
}

/// What `world`'s thread reads as everywhere a client can read it: the window `held` at the fence `fence`, a second
/// window attached now, the whole-transcript view, and all of them again after the thread is unloaded and read back.
/// Each is the log, whose rows are of the types `kinds`.
async fn reads_the_same_everywhere(world: &Fenced, a: &mixdog_core_api::mock::MockConnection, held: &mut HeldWindow, kinds: &[&str], fence: &str) {
    let (handle, id) = (world.handle.clone(), world.handle.id.clone());
    let log = at_fence(&handle, a, held, fence).await;
    assert_eq!(kinds_of(&log), kinds, "the log, {fence}");
    assert_eq!(view_kinds(&handle), kinds, "the whole-transcript view, {fence}");
    let (b, mut second) = positioned_window(&world.directory, &id, 11, "second").await;
    assert_eq!(at_fence(&handle, &b, &mut second, fence).await, log, "a second window, {fence}");
    assert!(second.loose.is_empty(), "a second window is sent no row beside its units, {fence}: {:?}", second.loose);
    world.directory.release(&id).await;
    let (c, mut again) = positioned_window(&world.directory, &id, 12, "again").await;
    let reloaded = world.directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    assert_eq!(at_fence(&reloaded, &c, &mut again, fence).await, log, "after a reload, {fence}");
    assert_eq!(view_kinds(&reloaded), kinds, "the whole-transcript view after a reload, {fence}");
    let history = world.directory.history_items(&id).await.expect("history");
    let read: Vec<String> =
        history.iter().map(|item| serde_json::to_value(item).expect("an item is JSON")["type"].as_str().unwrap_or_default().to_owned()).collect();
    assert_eq!(read, kinds, "the stored history, {fence}");
}

/// One response whose text streamed in `parts` parts, a tool call after each, committed as the one message it is, in
/// a turn that ends as `ending` says: each part is one row, once, in the window that saw it stream, in a second
/// window, through the ordered path, in the whole-transcript view and after a reload; no part is stored a second time.
async fn each_part_of_a_response_reads_once(parts: usize, ending: &str) {
    let mut world = Fenced::recorded().await;
    let handle = world.handle.clone();
    let (a, mut held) = positioned_window(&world.directory, &handle.id, 1, "a").await;
    let ordered = subscribed(&world.directory, &handle.id, 2, "o", false).await;
    let _ = ordered.drain_text();
    let case = format!("{parts} parts, {ending}");
    let prompt = format!("{}reply {ending}", "seg ".repeat(parts));
    let turn = world.start(&prompt).await;
    if ending == "pause" {
        world.paused().await;
        handle.interrupt(&TurnId::from(turn.clone()), None).expect("the stop");
    }
    world.idle().await;

    let texts = |items: &[Value]| -> Vec<String> {
        items.iter().filter(|item| item["type"] == "agentMessage").map(|item| item["text"].as_str().unwrap_or_default().to_owned()).collect()
    };
    // The ordered path: each row by its id, as a client folds what it is told.
    let whole = lane_frames(&ordered.drain_text_until(|frames| frames.iter().any(|frame| frame.contains("turn/completed"))).await);
    let mut told: Vec<(String, Value)> = Vec::new();
    for frame in whole.iter().filter(|frame| frame["method"] == "item/completed") {
        let item = frame["params"]["item"].clone();
        let id = item["id"].as_str().unwrap_or_default().to_owned();
        match told.iter_mut().find(|(known, _)| *known == id) {
            Some(row) => row.1 = item,
            None => told.push((id, item)),
        }
    }
    let told: Vec<Value> = told.into_iter().map(|(_, item)| item).collect();
    let expected: Vec<String> = texts(&told);
    assert_eq!(expected.len(), parts, "the ordered path, {case}: {told:?}");
    assert!(expected.iter().all(|text| text.starts_with("part ")), "{case}: {expected:?}");
    let mut distinct = expected.clone();
    distinct.dedup();
    assert_eq!(distinct, expected, "no part twice, {case}");

    let mut kinds = vec!["userMessage"];
    kinds.extend((0..parts).flat_map(|_| ["agentMessage", "toolCall"]));
    kinds.push("turnEnd");
    reads_the_same_everywhere(&world, &a, &mut held, &kinds, &case).await;
    let rows: Vec<Value> = held.units().iter().flat_map(|unit| unit["items"].as_array().cloned().unwrap_or_default()).collect();
    assert_eq!(texts(&rows), expected, "the window that saw them stream, {case}");
    let stored = world.directory.history_items(&handle.id).await.expect("history");
    let stored: Vec<Value> = stored.iter().map(|item| serde_json::to_value(item).expect("an item is JSON")).collect();
    assert_eq!(texts(&stored), expected, "the stored history, {case}");
}

/// A record codec that cannot encode a turn's `started` record: the turn's start is refused.
struct RefusesStarts;

impl super::seams::RecordCodec for RefusesStarts {
    fn encode(
        &self,
        lane: &mixdog_rt::InLane<mixdog_rt::CpuInteractive>,
        record: &mixdog_store::schema::record::Record,
    ) -> Result<super::seams::EncodedRecord, CoreError> {
        match record {
            mixdog_store::schema::record::Record::Run(run) if run.phase == mixdog_store::schema::record::RunPhase::Started => {
                Err(CoreError::Internal { incident_id: "start-refused".into() })
            }
            _ => super::store::StoreCodec.encode(lane, record),
        }
    }
}

/// A thread written before turns stored their end as a record, as the store holds it.
async fn old_thread(store: &Arc<dyn super::ThreadStore>, thread: &str) -> ThreadId {
    let commit = |value: Value| {
        let record: mixdog_store::schema::record::Record = serde_json::from_value(value).expect("a record");
        let encoded = super::seams::EncodedRecord(mixdog_store::encode::encode_record(record.clone()).expect("encodes"));
        super::seams::CommitRecord { record: Arc::new(record), encoded }
    };
    let item = |iid: &str, role: &str, prompt: Option<&str>, body: Value| {
        let mut record = json!({ "k": "item", "iid": iid, "turn": "oldturn", "role": role, "form": "message", "model": true, "visible": true, "refs": [], "body": { "inline": body } });
        if let Some(prompt) = prompt {
            record["prompt"] = json!({ "inline": prompt });
        }
        record
    };
    let done = json!({ "status": "done", "verb": "Completed", "elapsedMs": 1000, "checkpointId": "oldcp" });
    let rows: Vec<super::seams::CommitRecord> = [
        item("oldq", "user", Some("an old question"), json!({ "role": "user", "content": "an old question", "meta": { "transcript": { "messageId": "om1", "at": 1000 } } })),
        json!({ "k": "run", "rid": "oldturn", "phase": "started", "at": 1000 }),
        item(
            "olda",
            "assistant",
            None,
            json!({ "role": "assistant", "content": "an old answer", "meta": { "transcript": { "messageId": "om2", "at": 2000, "attemptId": "oldatt", "completion": done } } }),
        ),
        json!({ "k": "run", "rid": "oldturn", "phase": "completed", "at": 2000 }),
    ]
    .into_iter()
    .map(commit)
    .collect();
    let id = ThreadId::from(thread);
    let session =
        commit(json!({ "k": "session", "v": 2, "id": thread, "log_id": "4f1c2a9e0b7d3c5a6e8f9012", "header": { "inline": { "title": "old", "cwd": "/ws" } } }));
    let (store, created) = (store.clone(), id.clone());
    mixdog_rt::LaneToken::submit(mixdog_rt::testing::tokens().durability_io, &CancellationToken::new(), move |lane| {
        let (mut log, _) = store.create_log(lane, &created, &session).expect("created");
        log.commit(lane, &rows).expect("appended");
    })
    .expect("lane")
    .await
    .expect("job ran");
    id
}

/// Each run fails on exhausted provider quota with the reset the provider named, as the run host
/// reports it; the session shows the failed turn end and the quota settlement reads it.
fn quota_failure() -> Script {
    Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            RunOutcome::Failed(super::testing::quota_error(5000))
        })
    })
}

/// A subscription of `id` in the positioned projection, attached as the server attaches a subscribing reply: its
/// connection, its feed and id, and its snapshot frame.
async fn positioned_subscriber(
    directory: &SessionDirectory,
    id: &mixdog_core_api::ids::ThreadId,
    connection: u64,
    name: &'static str,
) -> (mixdog_core_api::mock::MockConnection, Arc<dyn mixdog_core_api::feed::FeedSource>, mixdog_core_api::ids::SubscriptionId, Value) {
    let conn = mixdog_core_api::mock::MockConnection::new(mixdog_core_api::ids::ConnectionId(connection), mixdog_core_api::mock::MockLimits::default());
    let (conn, feed, sub, snapshot, _) = positioned_subscriber_on(directory, id, conn, name).await;
    (conn, feed, sub, snapshot)
}

/// [`positioned_subscriber`] with the caller's limits and any frames drained behind the snapshot in the same batch.
async fn positioned_subscriber_on(
    directory: &SessionDirectory,
    id: &mixdog_core_api::ids::ThreadId,
    conn: mixdog_core_api::mock::MockConnection,
    name: &'static str,
) -> (mixdog_core_api::mock::MockConnection, Arc<dyn mixdog_core_api::feed::FeedSource>, mixdog_core_api::ids::SubscriptionId, Value, Vec<Value>) {
    let params = json!({ "threadId": id, "window": { "lastItems": 32 }, "positionedWindow": true });
    let handle =
        super::testing::awaiting(|| format!("the thread to open for {name}"), directory.open_handle(id, &CallContext::internal("test"))).await.expect("open");
    let resumed = super::testing::awaiting(|| format!("the reply to {name}'s thread/resume"), handle.request(request("thread/resume", params, name))).await;
    let Reply::Subscribe(reply) = resumed.expect("thread/resume") else {
        panic!("thread/resume subscribes");
    };
    let feed = reply.feed.clone();
    let sub = mixdog_core_api::ids::SubscriptionId::from(name);
    let attached = mixdog_core_api::feed::subscribe(&feed, sub.clone(), reply.window, reply.resume_from, &conn).expect("attach");
    mixdog_core_api::sink::ConnectionSink::send_control_release(&conn, bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
    let first = drained_until(&conn, &format!("{name}'s thread/snapshot"), |frames| frames.iter().any(|frame| frame.contains("thread/snapshot"))).await;
    let mut frames = lane_frames(&first).into_iter();
    let snapshot = frames.find(|frame| frame["method"] == "thread/snapshot").expect("a snapshot");
    (conn, feed, sub, snapshot, frames.collect())
}

/// Waits for the thread to be idle with every record stored and more than `before` rows in view: the count of rows. A
/// positioned snapshot holds a record in a range once it is stored.
async fn stored_rows(handle: &SessionHandle, before: usize) -> usize {
    eventually_on!(&[&handle.cell.stepped], || (settled_idle(handle) && rows(handle).len() > before).then_some(())).await;
    rows(handle).len()
}

/// The frames a mock connection wrote to its lanes, parsed.
fn lane_frames(frames: &[String]) -> Vec<Value> {
    frames
        .iter()
        .filter(|frame| !frame.starts_with("control:"))
        .filter_map(|frame| frame.split_once(':'))
        .map(|(_, frame)| serde_json::from_str(frame).expect("a lane frame is JSON"))
        .collect()
}

/// `thread/window/set` asked of `handle` for the subscription `sub` on `conn`: the lane frames drained up to the
/// `thread/window/changed` that answers `request_id`, and that frame.
async fn window_set(
    handle: &SessionHandle,
    conn: &mixdog_core_api::mock::MockConnection,
    sub: &str,
    base: u64,
    request_id: &'static str,
    want: Value,
) -> (Vec<Value>, Value) {
    let params = json!({ "threadId": handle.id, "subscriptionId": sub, "baseWindowVersion": base, "requestId": request_id, "want": want });
    let ctx = CallContext::connection(mixdog_core_api::sink::ConnectionSink::id(conn), mixdog_protocol::Origin::Local, CancellationToken::new());
    let asked = CoreRequest { ctx, ..request("thread/window/set", params, request_id) };
    super::testing::awaiting(|| format!("the reply to thread/window/set {request_id} of {sub}"), handle.request(asked)).await.expect("thread/window/set");
    let answers = |frame: &Value| frame["method"] == "thread/window/changed" && frame["params"]["requestId"] == request_id;
    let waiting_for = format!("the thread/window/changed answering {request_id} on {sub}'s connection");
    let drained = drained_until(conn, &waiting_for, |frames| lane_frames(frames).iter().any(answers)).await;
    let frames = lane_frames(&drained);
    let changed = frames.iter().find(|frame| answers(frame)).cloned().expect("the window change");
    (frames, changed)
}

/// [`mixdog_core_api::mock::MockConnection::drain_text_until`] under the tests' deadline: a wait that does not end fails naming
/// `waiting_for` and the frames it drained by then.
async fn drained_until(conn: &mixdog_core_api::mock::MockConnection, waiting_for: &str, mut done: impl FnMut(&[String]) -> bool) -> Vec<String> {
    let seen = Mutex::new(Vec::new());
    super::testing::awaiting(
        || format!("{waiting_for}; drained by then: {:?}", seen.lock().unwrap()),
        conn.drain_text_until(|frames| {
            *seen.lock().unwrap() = frames.to_vec();
            done(frames)
        }),
    )
    .await
}

/// The rig's text transcript with each record's rows at their history positions, as the stored records' own transcript
/// states them: a row with no position is of no record, and no range holds it.
struct PositionedText;

impl super::seams::Transcript for PositionedText {
    fn items(&self, lane: &mixdog_rt::InLane<mixdog_rt::CpuInteractive>, record: &mixdog_store::schema::record::ItemRecord) -> Vec<super::seams::Shown> {
        let mut shown = super::testing::TextTranscript.items(lane, record);
        let rows = shown.iter_mut().filter_map(|shown| match shown {
            super::seams::Shown::Item(item) => Some(item),
            super::seams::Shown::Update(_) => None,
        });
        // The text transcript shows a body's text alone: the reactions an amend stores ride the row, as the records' own
        // transcript shows them.
        let reactions = match &record.body {
            mixdog_store::schema::blob::Slot::Inline(body) => body.pointer("/meta/transcript/reactions").cloned(),
            mixdog_store::schema::blob::Slot::Blob(_) => None,
        };
        for (row, item) in rows.enumerate() {
            super::reads::mark_history_position(item, record.iid.as_str(), row);
            if let Some(reactions) = &reactions {
                super::view::meta_mut(item).ext.insert("reactions".into(), reactions.clone());
            }
        }
        shown
    }

    fn rows(&self, lane: &mixdog_rt::InLane<mixdog_rt::CpuInteractive>, record: &mixdog_store::schema::record::ItemRecord) -> Vec<(ThreadItem, usize)> {
        let rows = self.items(lane, record).into_iter().filter_map(|shown| match shown {
            super::seams::Shown::Item(item) => Some(item),
            super::seams::Shown::Update(_) => None,
        });
        rows.map(|item| {
            let bytes = serde_json::to_vec(&item).expect("protocol types serialize").len();
            (item, bytes)
        })
        .collect()
    }

    fn queued(&self, qid: &str, entry: &Value) -> Value {
        super::testing::TextTranscript.queued(qid, entry)
    }

    fn user_message(&self, input: &mixdog_app_protocol::v2::thread::TurnInput, originals_missing: u32) -> Value {
        super::testing::TextTranscript.user_message(input, originals_missing)
    }

    fn summary(&self, id: &ThreadId, header: &mixdog_store::schema::record::Header) -> mixdog_protocol::ThreadSummary {
        super::testing::TextTranscript.summary(id, header)
    }
}

/// A directory over the real store whose thread feeds are the core's, which hold positioned grants.
fn positioned_directory(rig: &Rig, store: Arc<dyn super::ThreadStore>) -> SessionDirectory {
    positioned_over(rig.deps_parts(store))
}

/// [`positioned_directory`] over `deps`, for a test that swaps one of them.
fn positioned_over(mut deps: super::SessionDeps) -> SessionDirectory {
    deps.transcript = Arc::new(PositionedText);
    deps.feeds = Arc::new(super::store::CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
    SessionDirectory::new(Arc::new(deps))
}

/// The turn "first" runs until it is cancelled; every other turn completes.
fn first_runs_until_cancelled(rig: &Rig) {
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            if run.port.input_durable().await.is_err() {
                return RunOutcome::Interrupted;
            }
            if matches!(&run.input.prompt, mixdog_protocol::PromptContent::Text(text) if text == "first") {
                run.cancel.cancelled().await;
                return RunOutcome::Interrupted;
            }
            RunOutcome::Completed(Default::default())
        })
    }));
}

/// The frames a positioned subscription was sent while the queued message "next" took over a turn: it was queued, then left
/// the queue with its row, and no `thread/frame` between held it in neither the queue nor the rows.
fn assert_next_left_the_queue_with_its_row(frames: &[Value]) {
    let is_next = |item: &Value| item["type"] == "userMessage" && item["displayText"] == "next";
    let holds_next = |frame: &Value| match frame["method"].as_str() {
        Some("item/completed") => is_next(&frame["params"]["item"]),
        Some("thread/transcript/changed") => frame["params"]["change"]["unit"]["items"].as_array().is_some_and(|items| items.iter().any(is_next)),
        _ => false,
    };
    let (mut queued, mut was_queued, mut row) = (false, false, false);
    for frame in frames {
        match frame["method"].as_str() {
            Some("thread/queue/changed") => {
                queued = frame["params"]["queued"].as_array().is_some_and(|rows| rows.iter().any(|queued| queued["text"] == "next"));
                was_queued |= queued;
            }
            Some("thread/frame") => assert!(!was_queued || queued || row, "a publication held the message in neither place: {frames:?}"),
            _ => row |= holds_next(frame),
        }
    }
    assert!(was_queued && !queued && row, "{frames:?}");
}

/// The last `thread/queue/changed` of `frames` still lists the message "next".
fn assert_next_still_queued(frames: &[Value]) {
    let last_queue = frames.iter().rev().find(|frame| frame["method"] == "thread/queue/changed").expect("the queue is told");
    assert!(last_queue["params"]["queued"].as_array().is_some_and(|rows| rows.iter().any(|queued| queued["text"] == "next")), "{frames:?}");
}

/// The real thread store (log writer, codec, index) over the data dir `data`
/// (`StoreThreads::over_data_dir`).
pub async fn real_store(data: &std::path::Path) -> Arc<dyn super::ThreadStore> {
    real_store_and_index(data).await.0
}

/// [`real_store`] with its index, for a test that closes it (`testing::DataDir`).
pub async fn real_store_and_index(data: &std::path::Path) -> (Arc<dyn super::ThreadStore>, mixdog_store::sqlite::SqliteStore) {
    use mixdog_core_api::domain::mock::MockOwnership;
    use mixdog_store::sqlite::SqliteStore;

    let tokens = mixdog_rt::testing::tokens();
    let root = data.to_path_buf();
    let index = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
        SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
    })
    .expect("lane")
    .await
    .expect("job ran")
    .expect("index");
    let ownership = Arc::new(MockOwnership::default());
    let store = super::StoreThreads::over_data_dir(data, index.clone(), ownership, tokens.maintenance_io).await.expect("the thread store");
    (Arc::new(store), index)
}

struct LiveEvents {
    rig: Rig,
    handle: Arc<SessionHandle>,
    _directory: SessionDirectory,
}

impl LiveEvents {
    fn items(&self) -> Vec<ThreadItem> {
        self.handle.cell.view.load_full().items.iter().map(|item| (**item).clone()).collect()
    }

    fn frames(&self) -> Vec<(u64, String, Value)> {
        self.rig.feeds.frames(self.handle.id.as_str())
    }

    fn notices(&self) -> Vec<Value> {
        self.items()
            .iter()
            .filter_map(|item| match item {
                ThreadItem::StatusRow { kind, meta, .. } if kind == "notice" => Some(serde_json::to_value(meta).expect("meta")),
                _ => None,
            })
            .collect()
    }
}

async fn run_live_events() -> LiveEvents {
    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let reasoning = ItemId::from("r1".to_owned());
            let item = ThreadItem::Reasoning { id: reasoning.clone(), summary: Vec::new(), content: Vec::new(), meta: Default::default() };
            run.port.item_started(item).await.expect("started");
            run.port.reasoning_delta(reasoning.clone(), "think ".into()).await.expect("delta");
            run.port.reasoning_delta(reasoning.clone(), "more".into()).await.expect("delta");
            run.port.reasoning_completed(reasoning, "think more".into()).await.expect("completed");
            run.port.notice("model switch failed".into(), mixdog_agent::env::Tone::Info).await.expect("notice");
            let excluded = "Tool \"mcp__x__broken\" was excluded from this session's requests: its input schema is invalid at / (bad). Fix the tool's schema or disable the tool.";
            run.port.notice(excluded.into(), mixdog_agent::env::Tone::Warn).await.expect("warn notice");
            let usage = mixdog_core_api::domain::provider::Usage { input_tokens: 10, output_tokens: 5, cache_read_tokens: 3, cache_write_tokens: 2, ..Default::default() };
            let tool = mixdog_core_api::domain::provider::ToolDefinition { name: "read".into(), description: "d".into(), input_schema: json!({ "type": "object" }), defer_loading: true, freeform: None };
            run.port
                .usage(crate::session::UsageReport {
                    iteration: 1,
                    usage,
                    model: "gpt-answered".into(),
                    requested_model: "gpt-asked".into(),
                    delta_tool_calls: 2,
                    request_ms: 340,
                    delta_prompt: 15,
                    send_tools: vec![tool].into(),
                    reasoning_tokens: Some(4),
                    reasoning_tokens_complete: true,
                    outgoing: Vec::new().into(),
                    sent_at_ms: 0,
                    input_excludes_cache: false,
                    tail_book: None,
                })
                .await
                .expect("usage");
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from(format!("s-{}", run.turn)),
                    role: Some("user".into()),
                    model: true,
                    visible: true,
                    body: json!({ "role": "user", "content": "steered", "meta": { "transcript": { "at": 1 } } }),
                    prompt: Some("steered words".into()),
                })
                .await
                .expect("commit");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "go", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    LiveEvents { rig, handle, _directory: directory }
}

async fn on_lane_io<R: Send + 'static>(
    store: &Arc<dyn super::ThreadStore>,
    job: impl FnOnce(&dyn super::ThreadStore, &mixdog_rt::InLane<mixdog_rt::InteractiveIo>) -> Result<R, CoreError> + Send + 'static,
) -> R {
    use mixdog_rt::LaneToken;
    let tokens = mixdog_rt::testing::tokens();
    let store = store.clone();
    tokens.interactive_io.submit(&CancellationToken::new(), move |lane| job(store.as_ref(), lane)).expect("lane").await.expect("job ran").expect("read")
}

const MARKED_CODE: &str = "482913";

async fn thread_store_over(data: &std::path::Path) -> Arc<super::StoreThreads> {
    use mixdog_core_api::domain::mock::MockOwnership;
    let tokens = mixdog_rt::testing::tokens();
    let root = data.to_path_buf();
    let index = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
        mixdog_store::sqlite::SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
    })
    .expect("lane")
    .await
    .expect("job ran")
    .expect("index");
    Arc::new(super::StoreThreads::over_data_dir(data, index, Arc::new(MockOwnership::default()), tokens.maintenance_io).await.expect("the thread store"))
}

#[allow(clippy::disallowed_methods, reason = "the test reads the written files")]
fn holds_marked_code(path: &std::path::Path) -> bool {
    std::fs::read(path).is_ok_and(|bytes| bytes.windows(MARKED_CODE.len()).any(|w| w == MARKED_CODE.as_bytes()))
}

#[allow(clippy::disallowed_methods, reason = "the test reads the written files")]
fn files_holding_marked_code(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if holds_marked_code(&path) {
                out.push(path);
            }
        }
    }
    out
}

// ---- the retained working indicator: a run stage is the spinner's state, not an event a client reconstructs ----

/// The spinner of the acked view, as every client folds it.
fn spinner_of(handle: &SessionHandle) -> Option<Value> {
    handle.cell.view.load_full().state.runtime.as_ref().and_then(|runtime| runtime.spinner.clone())
}

/// One turn whose script performs `steps` in order and ends as `ending` says. `hold` waits for `gate`; a stage sent after the run
/// ended (`late`) is raised by a task of the run's own port once `late` is notified.
struct StageTurn {
    _directory: SessionDirectory,
    handle: Arc<SessionHandle>,
    gate: Arc<tokio::sync::Notify>,
    late: Arc<tokio::sync::Notify>,
    turn_id: TurnId,
}

async fn spinner_where(rig: &Rig, run: &StageTurn, _what: &str, ok: impl Fn(&Value) -> bool + Sync) -> Value {
    eventually_on!(&[&rig.feeds.published, &run.handle.cell.stepped], || spinner_of(&run.handle).filter(|spinner| ok(spinner))).await
}

async fn spinner_gone(rig: &Rig, run: &StageTurn) {
    eventually_on!(&[&rig.feeds.published, &run.handle.cell.stepped], || (idle(&run.handle) && spinner_of(&run.handle).is_none()).then_some(())).await;
}

/// A client attaching now: the spinner its first snapshot carries.
pub(crate) async fn attached_spinner(handle: &Arc<SessionHandle>, connection: u64) -> Value {
    attached_runtime(handle, connection).await["spinner"].clone()
}

/// A client attaching now: the runtime section its first snapshot carries.
pub(crate) async fn attached_runtime(handle: &Arc<SessionHandle>, connection: u64) -> Value {
    use mixdog_core_api::mock::{MockConnection, MockLimits};
    use mixdog_core_api::sink::ConnectionSink;
    let resume = request("thread/resume", json!({ "threadId": handle.id, "window": { "lastItems": 10 } }), &format!("op-resume-{connection}"));
    let Reply::Subscribe(resumed) = handle.request(resume).await.expect("thread/resume") else { panic!("thread/resume subscribes") };
    let client = MockConnection::new(ConnectionId(connection), MockLimits::default());
    let attached =
        mixdog_core_api::feed::subscribe(&resumed.feed, mixdog_core_api::ids::SubscriptionId::from("client"), resumed.window, None, &client).expect("attach");
    client.send_control_release(bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
    let texts = client.drain_text_until(|texts| texts.iter().any(|text| text.contains("thread/snapshot"))).await;
    // `drain_text` names the lane before the frame (`<subscription>:{...}`).
    let frame = texts.iter().find(|text| text.contains("thread/snapshot")).expect("a snapshot");
    serde_json::from_str::<Value>(&frame[frame.find('{').expect("a json frame")..]).expect("a frame")["params"]["state"]["runtime"].clone()
}

async fn stage_turn(rig: &Rig, steps: &'static [&'static str], ending: &'static str) -> StageTurn {
    use super::run::CallMark;
    use mixdog_core_ports::ports::threads::Section;
    let gate = Arc::new(tokio::sync::Notify::new());
    let late = Arc::new(tokio::sync::Notify::new());
    let (held, after) = (gate.clone(), late.clone());
    rig.set_script(Arc::new(move |run| {
        let (held, after) = (held.clone(), after.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            for step in steps {
                match *step {
                    // A cancelled run leaves its hold, as a real run leaves what it waits on.
                    "hold" => tokio::select! {
                        _ = held.notified() => {}
                        _ = run.cancel.cancelled() => {}
                    },
                    "reconnecting" => run
                        .port
                        .stage(
                            "reconnecting".into(),
                            Some(json!({
                                "reasonClass": "overloaded",
                                "attempt": 2,
                                "max": 5,
                                "waitMs": 60_000,
                                "message": "Retrying",
                                "retryAt": super::spinner::core_now_ms() + 60_000,
                            })),
                        )
                        .await
                        .expect("shown"),
                    "streaming" => run.port.call_mark(CallMark::Streaming).await.expect("shown"),
                    "tool" => run.port.call_mark(CallMark::ToolCall).await.expect("shown"),
                    "quiet" => run.port.section(Section::SpinnerQuiet(Some(json!({ "quietMs": 30_000 })))).await.expect("shown"),
                    "resumed" => run.port.section(Section::SpinnerQuiet(None)).await.expect("shown"),
                    stage => run.port.stage(stage.into(), None).await.expect("shown"),
                }
            }
            let port = run.port.clone();
            tokio::spawn(async move {
                after.notified().await;
                let _ = port.stage("compacting".into(), None).await;
                let _ = port.stage("reconnecting".into(), Some(json!({ "message": "late", "retryAt": super::spinner::core_now_ms() + 60_000 }))).await;
            });
            match ending {
                // Not a quota error: that one schedules a replay of the turn, which is another turn.
                "failed" => RunOutcome::Failed(mixdog_protocol::TurnError { message: "the run broke".into(), data: json!({}), provider_error: None }),
                "interrupted" => {
                    run.cancel.cancelled().await;
                    RunOutcome::Interrupted
                }
                _ => RunOutcome::Completed(Default::default()),
            }
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let started = turn(&handle, "go", "op-1").await;
    let turn_id = TurnId::from(started["turnId"].as_str().expect("turn id"));
    StageTurn { _directory: directory, handle, gate, late, turn_id }
}

/// Returns once the actor has taken a message of its inbox. The loop is biased (jobs and deadlines before the inbox), so every
/// timer that is due, and every job it queued, was handled first.
pub async fn caught_up(handle: &SessionHandle) {
    let (tx, taken) = tokio::sync::oneshot::channel();
    handle.inbox.send(super::actor::Inbox::QuotaFacts { tx }).await.expect("the actor takes the inbox");
    crate::session::testing::awaiting(|| "the actor to take a message of its inbox".to_owned(), taken).await.expect("the actor answers");
}

fn drain(stage: DrainStage) -> DrainRequest {
    DrainRequest { stage, max_priority: Priority::Next }
}

pub fn runs_started(rig: &Rig, id: &ThreadId) -> usize {
    use mixdog_store::schema::record::Record;
    use mixdog_store::schema::record::RunPhase;
    rig.store.records(id).into_iter().filter(|(_, record)| matches!(record, Record::Run(run) if run.phase == RunPhase::Started)).count()
}

pub async fn start_with_session(directory: &SessionDirectory, session: Value) -> Arc<SessionHandle> {
    let reply = directory
        .request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": "/ws", "session": session }), "op-start"))
        .await
        .expect("thread/start");
    let Reply::Subscribe(started) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(started.result["thread"]["id"].as_str().expect("thread id"));
    directory.handle(&id).expect("loaded")
}

/// Runs whose `created` moves the just-created thread onto another route, as the route hop moves one out of quota, and
/// keep each thread they were given.
struct StartingRuns {
    inner: Arc<super::testing::ScriptRuns>,
    directory: std::sync::OnceLock<std::sync::Weak<SessionDirectory>>,
    created: Mutex<Vec<ThreadId>>,
}

impl super::RunFactory for StartingRuns {
    fn start(&self, run: super::RunStart) -> std::pin::Pin<Box<dyn std::future::Future<Output = RunOutcome> + Send>> {
        super::RunFactory::start(&*self.inner, run)
    }

    fn crashed(&self, run: super::CrashedRun) -> super::CrashedRows {
        super::RunFactory::crashed(&*self.inner, run)
    }

    fn created(&self, thread: ThreadId) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        lock(&self.created).push(thread.clone());
        let handle = self.directory.get().and_then(std::sync::Weak::upgrade).and_then(|directory| directory.handle(&thread));
        Box::pin(async move {
            let handle = handle.expect("the created thread is loaded");
            let set = json!({ "provider": "fallback-provider", "model": "fallback-model" });
            let patch = CoreRequest {
                method: Method("thread/header/patch"),
                params: json!({ "threadId": thread, "set": set, "unset": [] }),
                op: None,
                ctx: CallContext::internal("route"),
            };
            handle.request(patch).await.expect("the route moves");
        })
    }
}

fn starting_directory(rig: &Rig) -> (Arc<SessionDirectory>, Arc<StartingRuns>) {
    let runs = Arc::new(StartingRuns { inner: rig.runs.clone(), directory: std::sync::OnceLock::new(), created: Mutex::default() });
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.runs = runs.clone();
    let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
    assert!(runs.directory.set(Arc::downgrade(&directory)).is_ok());
    (directory, runs)
}

fn route_of(directory: &SessionDirectory, thread: &ThreadId) -> (Value, Value) {
    let header = directory.handle(thread).expect("loaded").cell.header.load_full();
    (header.get("provider").cloned().unwrap_or(Value::Null), header.get("model").cloned().unwrap_or(Value::Null))
}

/// The real review, told apart by when its seals return: a turn settles after at most
/// `TURN_CLEANUP_SETTLE` of waiting for its seal, which then goes on detached, so a reader waits
/// for the seal's own end and not for the turn's.
struct SealWatch {
    inner: Arc<dyn mixdog_core_api::turn_review::TurnReviewApi>,
    sealed: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl mixdog_core_api::turn_review::TurnReviewApi for SealWatch {
    async fn record_call(&self, a: &str, b: &str, c: &str, d: Vec<mixdog_core_api::turn_review::CallChange>) {
        self.inner.record_call(a, b, c, d).await
    }
    async fn record_tool_changes(&self, a: &str, b: &str, c: Vec<mixdog_core_api::turn_review::CallChange>) {
        self.inner.record_tool_changes(a, b, c).await
    }
    fn take_call_diff(&self, a: &str) -> Option<String> {
        self.inner.take_call_diff(a)
    }
    fn note_change(&self, a: Option<&[String]>) {
        self.inner.note_change(a)
    }
    async fn begin_turn(&self, a: &str, b: &str, c: mixdog_core_api::turn_review::TurnOpen) -> Option<mixdog_core_api::turn_review::TurnToken> {
        self.inner.begin_turn(a, b, c).await
    }
    fn close_turn(&self, a: &str, b: &str) {
        self.inner.close_turn(a, b);
    }
    async fn complete_turn(&self, a: &str, b: Option<&mixdog_core_api::turn_review::TurnToken>) -> bool {
        let done = self.inner.complete_turn(a, b).await;
        self.sealed.notify_one();
        done
    }
    fn begin_agent_review(&self, a: &str, b: &str, c: &str, d: &str) -> Option<Box<dyn mixdog_core_api::turn_review::AgentReview>> {
        self.inner.begin_agent_review(a, b, c, d)
    }
    fn forget_session(&self, a: &str) {
        self.inner.forget_session(a)
    }
    async fn turn_review_diff(&self, a: &str, b: &str, c: mixdog_core_api::turn_review::ReviewRead) -> mixdog_core_api::turn_review::Reply {
        self.inner.turn_review_diff(a, b, c).await
    }
    async fn turn_review_file_patch(&self, a: &str, b: &str, c: &str) -> mixdog_core_api::turn_review::Reply {
        self.inner.turn_review_file_patch(a, b, c).await
    }
    async fn session_review_diff(&self, a: &str, b: &str) -> mixdog_core_api::turn_review::Reply {
        self.inner.session_review_diff(a, b).await
    }
    async fn session_review_file_patch(&self, a: &str, b: &str, c: &str, d: &str) -> mixdog_core_api::turn_review::Reply {
        self.inner.session_review_file_patch(a, b, c, d).await
    }
    async fn revert_turn_review(&self, a: &str, b: &str, c: &str) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
        self.inner.revert_turn_review(a, b, c).await
    }
    async fn revert_turn_review_file(
        &self,
        a: &str,
        b: &str,
        c: &str,
        d: &str,
    ) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
        self.inner.revert_turn_review_file(a, b, c, d).await
    }
    async fn turn_changes(
        &self,
        a: &str,
        b: mixdog_core_api::turn_review::ChangesRead,
    ) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
        self.inner.turn_changes(a, b).await
    }
    async fn revert_turn_changes(
        &self,
        a: &str,
        b: &str,
        c: Option<&str>,
        d: f64,
    ) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
        self.inner.revert_turn_changes(a, b, c, d).await
    }
    async fn reapply_turn_changes(
        &self,
        a: &str,
        b: &str,
        c: Option<&str>,
        d: f64,
    ) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
        self.inner.reapply_turn_changes(a, b, c, d).await
    }
    async fn clear_change_history(&self, a: &str) -> Result<mixdog_core_api::turn_review::Reply, mixdog_core_api::turn_review::ReviewError> {
        self.inner.clear_change_history(a).await
    }
}

/// The Goal runtime with a held `turn_settled`.
pub(crate) struct HeldSettle {
    pub(crate) goals: mixdog_core_goal::goal::GoalRuntime,
    pub(crate) release: Arc<tokio::sync::Notify>,
    pub(crate) settled: Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait::async_trait]
impl mixdog_core_goal::goal::hooks::GoalTurnHooks for HeldSettle {
    async fn turn_started(&self, thread: &ThreadId) -> mixdog_core_goal::goal::GoalResult<Option<mixdog_core_goal::goal::js::Goal>> {
        mixdog_core_goal::goal::hooks::GoalTurnHooks::turn_started(&self.goals, thread).await
    }
    async fn turn_settled(&self, thread: &ThreadId, detail: Value) -> mixdog_core_goal::goal::GoalResult<Option<mixdog_core_goal::goal::js::Goal>> {
        self.release.notified().await;
        let goal = mixdog_core_goal::goal::hooks::GoalTurnHooks::turn_settled(&self.goals, thread, detail).await;
        self.settled.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        goal
    }
    async fn archive_completed_on_user_input(&self, thread: &ThreadId) -> mixdog_core_goal::goal::GoalResult<Option<mixdog_core_goal::goal::js::Goal>> {
        mixdog_core_goal::goal::hooks::GoalTurnHooks::archive_completed_on_user_input(&self.goals, thread).await
    }
    async fn reactivate_usage_limited(
        &self,
        thread: &ThreadId,
        goal_id: &str,
        admission: mixdog_core_goal::goal::Admission,
    ) -> mixdog_core_goal::goal::GoalResult<Option<mixdog_core_goal::goal::js::Goal>> {
        mixdog_core_goal::goal::hooks::GoalTurnHooks::reactivate_usage_limited(&self.goals, thread, goal_id, admission).await
    }
}

#[async_trait::async_trait]
impl mixdog_core_goal::goal::hooks::GoalContinuationHooks for HeldSettle {
    async fn continuation(
        &self,
        thread: &ThreadId,
        input: mixdog_core_goal::goal::ContinuationInput,
    ) -> mixdog_core_goal::goal::GoalResult<mixdog_core_goal::goal::Continuation> {
        mixdog_core_goal::goal::hooks::GoalContinuationHooks::continuation(&self.goals, thread, input).await
    }
    fn reset_continuation_rules(&self, thread: &ThreadId) -> mixdog_core_goal::goal::GoalResult<()> {
        mixdog_core_goal::goal::hooks::GoalContinuationHooks::reset_continuation_rules(&self.goals, thread)
    }
}

#[async_trait::async_trait]
impl mixdog_core_goal::goal::hooks::GoalViewHooks for HeldSettle {
    async fn goal_status(&self, thread: &ThreadId) -> mixdog_core_goal::goal::GoalResult<Option<mixdog_core_goal::goal::js::Goal>> {
        mixdog_core_goal::goal::hooks::GoalViewHooks::goal_status(&self.goals, thread).await
    }
    async fn stored_goal(&self, thread: &ThreadId) -> mixdog_core_goal::goal::GoalResult<Option<mixdog_core_goal::goal::js::Goal>> {
        mixdog_core_goal::goal::hooks::GoalViewHooks::stored_goal(&self.goals, thread).await
    }
    async fn goal_control(&self, thread: &ThreadId, request: Value) -> mixdog_core_goal::goal::GoalResult<Value> {
        mixdog_core_goal::goal::hooks::GoalViewHooks::goal_control(&self.goals, thread, request).await
    }
    fn on_goal_change(&self, listener: Box<dyn Fn(&mixdog_core_goal::goal::GoalEvent) + Send + Sync>) -> mixdog_core_goal::goal::Subscription {
        mixdog_core_goal::goal::hooks::GoalViewHooks::on_goal_change(&self.goals, listener)
    }
}

/// No reading is asked of it in these tests.
struct NoUsage;

#[async_trait::async_trait]
impl super::quota_resume_host::QuotaUsage for NoUsage {
    async fn usable(&self, _: &str, _: &str) -> Result<bool, super::quota_resume_scheduler::UsageError> {
        unreachable!("the fire is driven directly")
    }
}

mod approvals;
mod call_states;
mod clear_and_attach;
mod compaction_records;
mod control_threads;
mod eviction_and_recovery;
mod followed_tail;
mod goal_and_quota;
mod held_prompts_and_wakes;
mod over_real_store;
mod positioned_windows;
mod queue_refusals;
mod rooms_and_lanes;
mod sensitive_values;
mod spinner_and_prompt_history;
mod stages;
mod steer;
mod thread_operations;
mod thread_start;
mod turn_review;
mod usage;
