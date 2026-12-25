use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use crate::session::failure_record::{Route, log_failure, task_failure_text};
use async_trait::async_trait;
use mixdog_agent::agent_tool::flow::handoff::handoff_content;
use mixdog_agent::agent_tool::flow::seams::AssistantText;
use mixdog_agent::agent_tool::flow::seams::TurnError;
use mixdog_agent::agent_tool::flow::seams::TurnRequest;
use mixdog_agent::agent_tool::flow::seams::TurnResult;
use mixdog_agent::agent_tool::flow::seams::TurnSessions;
use mixdog_agent::agent_tool::flow::stages::TurnStage;
use mixdog_agent::agent_tool::flow::stages::TurnStages;
use mixdog_app_protocol::v2::thread::TurnInput;
use mixdog_core_api::Reply;
use mixdog_core_api::ThreadHandle;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::OpId;
use mixdog_protocol::PromptContent;
use mixdog_protocol::SubmitOptions;
use serde_json::json;
use tokio::sync::oneshot;

use crate::session::control::AgentStart;
use crate::session::seams::AgentTurn;
use crate::session::seams::RunOutcome;
use mixdog_agent::agent_tool::flow::seams::OwnerNotify;
use mixdog_agent::agent_tool::flow::seams::RowUpdate;
use mixdog_agent::agent_tool::flow::seams::SessionNames;
use mixdog_agent::agent_tool::flow::seams::TaskStarts;
use mixdog_agent::agent_tool::flow::seams::TurnListener;
use mixdog_agent::agent_tool::flow::seams::TurnSource;
use mixdog_agent::agent_tool::flow::seams::Unobserve;
use mixdog_agent::agent_tool::flow::seams::WorkerInbox;
use mixdog_agent::agent_tool::flow::seams::WorkerRows;
use mixdog_agent::agent_tool::scope::clean;
use mixdog_agent::agent_tool::scope::clean_str;
use mixdog_core_api::ids::ThreadId;
use serde_json::Value;

use super::AgentRegistry;
use super::Row;
use crate::session::SessionDirectory;

/// A worker's `turn/start` on its session, owned so that it can outlive the job that sent it.
type PendingStart = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Reply, mixdog_core_api::CoreError>> + Send>>;

impl SessionNames for AgentRegistry {
    /// A worker's own tag, from its turn: its session is loaded, or its row held.
    fn tag_for_session(&self, session_id: &str) -> Option<String> {
        self.held_tag_for_session(session_id)
    }

    /// `sessionOf(sessionId).agent`: the loaded session's, else its worker row's.
    fn agent(&self, session_id: &str) -> Option<String> {
        let agent = clean(self.held_session_of(session_id)?.get("agent"));
        (!agent.is_empty()).then_some(agent)
    }
}

/// A row update as `upsertWorkerSessionDeferred`'s patch.
fn patch(update: RowUpdate) -> Row {
    let mut extra = Row::new();
    let mut put = |key: &str, value: Option<String>| {
        if let Some(value) = value {
            extra.insert(key.to_owned(), Value::String(value));
        }
    };
    put("status", update.status);
    put("stage", update.stage);
    put("turnStartedAt", update.turn_started_at);
    put("finishedAt", update.finished_at);
    put("failureReason", update.failure_reason);
    if let Some(task) = update.task_id {
        extra.insert("task_id".into(), task.map_or(Value::Null, Value::String));
    }
    extra
}

#[async_trait]
impl WorkerRows for AgentRegistry {
    /// `upsertWorkerSessionDeferred(sessionOf(sessionId), tag, patch)`: the session is loaded, or its row held for the
    /// dispatch ([`WorkerRows::hold`]).
    fn upsert(&self, session_id: &str, tag: Option<&str>, update: RowUpdate) {
        let Some(session) = self.held_session_of(session_id) else { return };
        self.upsert_session_row(&session, tag.unwrap_or_default(), &patch(update));
    }

    async fn hold(&self, session_id: &str) -> Box<dyn Send> {
        Box::new(self.pin(session_id).await)
    }
}

/// `MAX_CALLS` of `agent-task-starts.mjs`.
const MAX_CALLS: usize = 1000;

/// The agent task ids each `agent` tool call started, keyed by the tool call id, until the
/// tool batch takes them for that call's result message (`agentTaskIds`).
#[derive(Default)]
pub struct AgentTaskStarts(Mutex<VecDeque<(String, Vec<String>)>>);

impl AgentTaskStarts {
    /// `takeAgentTaskStarts`: the task ids tool call `tool_call_id` started, forgotten once taken.
    pub fn take(&self, tool_call_id: &str) -> Vec<String> {
        let call = mixdog_js::js_trim(tool_call_id);
        let mut calls = self.0.lock().unwrap_or_else(|p| p.into_inner());
        match calls.iter().position(|(id, _)| id == call) {
            Some(at) => calls.remove(at).map(|(_, ids)| ids).unwrap_or_default(),
            None => Vec::new(),
        }
    }
}

impl TaskStarts for AgentTaskStarts {
    fn take(&self, tool_call_id: &str) -> Vec<String> {
        AgentTaskStarts::take(self, tool_call_id)
    }

    /// `recordAgentTaskStart`: a call seen again keeps its place, as a JS `Map` does.
    fn record(&self, tool_call_id: &str, task_id: &str) {
        let (call, id) = (mixdog_js::js_trim(tool_call_id), mixdog_js::js_trim(task_id));
        if call.is_empty() || id.is_empty() {
            return;
        }
        let mut calls = self.0.lock().unwrap_or_else(|p| p.into_inner());
        match calls.iter_mut().find(|(c, _)| c == call) {
            Some((_, ids)) if !ids.iter().any(|t| t == id) => ids.push(id.to_owned()),
            Some(_) => {}
            None => calls.push_back((call.to_owned(), vec![id.to_owned()])),
        }
        while calls.len() > MAX_CALLS {
            calls.pop_front();
        }
    }
}

/// Subscription ids of turn observers.
static NEXT_OBSERVER: AtomicU64 = AtomicU64::new(1);

impl TurnSource for SessionDirectory {
    /// `observeSessionTurns`: a session this process runs reports its turns (start, then the
    /// run host's final result unchanged); one it does not host reports none.
    fn observe_session_turns(&self, session_id: &str, listener: Arc<dyn TurnListener>) -> Option<Unobserve> {
        let handle = self.handle(&ThreadId::from(clean_str(session_id).as_str()))?;
        let id = NEXT_OBSERVER.fetch_add(1, Ordering::Relaxed);
        handle.cell.turn_listeners.lock().unwrap_or_else(|p| p.into_inner()).push((id, listener));
        let cell = Arc::downgrade(&handle.cell);
        Some(Box::new(move || {
            if let Some(cell) = cell.upgrade() {
                cell.turn_listeners.lock().unwrap_or_else(|p| p.into_inner()).retain(|(at, _)| *at != id);
            }
        }))
    }
}

/// `NON_PERSISTENT_TOOL_STATUSES`.
const NON_PERSISTENT: [&str; 3] = ["running", "pending", "queued"];

pub(crate) fn model_visible(text: &str, meta: &Value) -> Option<String> {
    let message = mixdog_js::js_trim(text);
    if message.is_empty() || meta.get("model_visible") == Some(&Value::Bool(false)) {
        return None;
    }
    let status = clean(meta.get("status")).to_lowercase();
    if NON_PERSISTENT.contains(&status.as_str()) {
        return None;
    }
    mixdog_protocol::text_class::parse_task_notification(message).map(|_| message.to_owned())
}

/// The model-visible completion queue of a session (`enqueueCompletion`): the session takes it at
/// its next model-call boundary, or an idle one turns for it. One completion is one entry,
/// addressed by its execution.
pub struct SessionCompletions {
    directory: Arc<SessionDirectory>,
}

impl SessionCompletions {
    pub fn new(directory: Arc<SessionDirectory>) -> Self {
        Self { directory }
    }

    /// Shows the completion to the live session (`card`), then queues its model-visible text, in
    /// that order, on one task. The queue write opens a session not loaded.
    fn deliver(&self, target: String, text: &str, meta: Value, card: bool, queue: Option<String>) {
        let directory = self.directory.clone();
        let content = text.to_owned();
        // The report holds the loops waiting on its execution until the queue has it: taken here, while the execution's own
        // hold still lives, and let go of once the queue took its own.
        let task = clean(meta.get("execution_id"));
        let hold = queue.as_ref().filter(|_| !task.is_empty()).and_then(|_| directory.provenance()?.hold(&task));
        drop(mixdog_rt::spawn("session-completion", mixdog_rt::TaskClass::Work, async move {
            let _hold = hold;
            let thread = ThreadId::from(target.as_str());
            if card {
                directory.show_completion_card(&thread, content, meta.clone(), queue.is_some()).await;
            }
            if let Some(visible) = queue {
                let field = |key: &str| clean(meta.get(key));
                let (surface, task, status) = (field("execution_surface"), field("execution_id"), field("status"));
                directory.queue_completion(&thread, &surface, &task, &status, visible, meta.get("card").cloned()).await;
            }
        }));
    }
}

impl WorkerInbox for SessionCompletions {
    /// `enqueueCompletionMessage(sessionId, text, meta)`: the worker's own queue only (no
    /// listener sees it).
    fn enqueue_completion(&self, session_id: &str, text: &str, meta: &Value) -> bool {
        let target = clean_str(session_id);
        let Some(visible) = model_visible(text, meta) else { return false };
        if target.is_empty() {
            return false;
        }
        self.deliver(target, text, meta.clone(), false, Some(visible));
        true
    }
}

/// The agent tool takes a worker's wake: its send flow runs it as a job of the worker's owner.
impl crate::session::WorkerWakes for Arc<mixdog_agent::agent_tool::flow::send::SendFlowImpl> {
    fn wake(&self, thread: &ThreadId, handoff: crate::session::WakeHandoff) -> bool {
        let (flow, session) = (self.clone(), thread.as_str().to_owned());
        // A wake that cannot dispatch has nobody to tell: the completion stays queued for the worker's next turn or wake, and
        // Node writes the failure to stderr (`send-flow.mjs:340-344`).
        drop(mixdog_rt::spawn("agent-completion-wake", mixdog_rt::TaskClass::Work, async move {
            if let Err(error) = flow.wake_worker(&session, Box::new(handoff)).await {
                mixdog_rt::node_stderr!("[agent] completion wake failed session={session}: {error}");
            }
        }));
        true
    }
}

impl OwnerNotify for SessionCompletions {
    fn notify(&self, owner_session_id: &str, text: &str, meta: &Value) -> bool {
        let owner = clean_str(owner_session_id);
        if owner.is_empty() {
            return false;
        }
        let mut owner_meta = meta.as_object().cloned().unwrap_or_default();
        owner_meta.insert("caller_session_id".into(), Value::String(owner.clone()));
        owner_meta.shift_remove("routing_session_id");
        let owner_meta = Value::Object(owner_meta);
        let handle = self.directory.handle(&ThreadId::from(owner.as_str()));
        let live = handle.is_some();
        let closed = handle.is_some_and(|handle| handle.cell.header.load().get("closed") == Some(&Value::Bool(true)));
        let queue = if closed { None } else { model_visible(text, &owner_meta) };
        let queued = queue.is_some();
        if live || queued {
            self.deliver(owner, text, owner_meta, live, queue);
        }
        live || queued
    }
}

/// What a settled worker session still pins in this process besides its thread: the read-dedup
/// caches, side questions and read-only worker snapshots (`unloadSessionRuntime`,
/// `session-close.mjs:344`). Owner: WP-RUN-HOST.
pub trait RuntimeRelease: Send + Sync {
    fn release(&self, thread: &ThreadId, reason: &str);
}

/// `assistantMessageText(content)`: a string, else the `text`/`output_text` parts joined by a
/// line break.
fn assistant_message_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter(|part| matches!(part.get("type").and_then(Value::as_str), Some("text" | "output_text")))
            .map(|part| part.get("text").and_then(Value::as_str).unwrap_or_default())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// `replayItemText(item)`.
fn replay_item_text(item: &Value) -> String {
    if !item.is_object() {
        return String::new();
    }
    let text = |item: &Value| item.get("text").and_then(Value::as_str).unwrap_or_default().to_owned();
    match item.get("type").and_then(Value::as_str) {
        Some("message") => assistant_message_text(item.get("content")),
        Some("text" | "output_text") => text(item),
        None if item.get("thought") != Some(&Value::Bool(true)) => text(item),
        _ => String::new(),
    }
}

/// `providerReplayText(replay)`: the visible text of a replay envelope's items.
fn provider_replay_text(replay: Option<&Value>) -> String {
    let items = replay.and_then(|replay| replay.get("items")).and_then(Value::as_array);
    items.into_iter().flatten().map(replay_item_text).filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use mixdog_protocol::ThreadItem as ThreadItemKind;
    use serde_json::json;

    use super::*;

    #[test]
    fn task_starts_are_kept_per_call_until_taken() {
        let starts = AgentTaskStarts::default();
        starts.record(" call-1 ", "task-a");
        starts.record("call-1", "task-a");
        starts.record("call-1", "task-b");
        starts.record("", "task-c");
        assert_eq!(starts.take("call-1"), ["task-a", "task-b"]);
        assert!(starts.take("call-1").is_empty(), "forgotten once taken");
        for n in 0..=MAX_CALLS {
            starts.record(&format!("c{n}"), "t");
        }
        assert!(starts.take("c0").is_empty(), "the oldest call goes past the cap");
        assert_eq!(starts.take(&format!("c{MAX_CALLS}")), ["t"]);
    }

    #[test]
    fn a_row_update_is_the_deferred_upserts_patch() {
        let update = RowUpdate {
            status: Some("failed".into()),
            stage: Some("failed".into()),
            task_id: Some(None),
            failure_reason: Some("stalled".into()),
            ..RowUpdate::default()
        };
        assert_eq!(Value::Object(patch(update)), json!({ "status": "failed", "stage": "failed", "failureReason": "stalled", "task_id": null }));
    }

    const ENVELOPE: &str =
        "<task-notification>\n<task-id>t1</task-id>\n<status>completed</status>\n<summary>Agent \"rev\" completed</summary>\n</task-notification>";

    #[test]
    fn only_a_model_visible_envelope_is_queued() {
        let envelope = ENVELOPE;
        assert_eq!(model_visible(envelope, &json!({ "status": "completed" })).as_deref(), Some(envelope));
        assert_eq!(model_visible(envelope, &json!({ "model_visible": false })), None);
        assert_eq!(model_visible(envelope, &json!({ "status": "Running" })), None);
        assert_eq!(model_visible("background task\ntask_id: t1", &json!({})), None);
        assert_eq!(model_visible("  ", &json!({})), None);
    }

    #[derive(Default)]
    struct Heard(Mutex<Vec<String>>);
    impl TurnListener for Heard {
        fn turn_started(&self, start: mixdog_agent::agent_tool::flow::seams::TurnStart) {
            self.0.lock().unwrap().push(format!("start {}", start.turn_id.len() > 0));
        }
        fn turn_settled(&self, outcome: mixdog_agent::agent_tool::flow::seams::TurnOutcome) {
            let result = outcome.result.map(|r| format!("{}/{}", r.content, r.iterations)).unwrap_or_default();
            self.0.lock().unwrap().push(format!("settled {} {result}", outcome.done));
        }
    }

    struct Released(Mutex<Vec<String>>);
    impl RuntimeRelease for Released {
        fn release(&self, thread: &ThreadId, reason: &str) {
            self.0.lock().unwrap().push(format!("{thread} {reason}"));
        }
    }

    fn worker_request(session: &ThreadId, prompt: &str, submission: &str, on_terminal_result: Option<Arc<dyn Fn(&TurnResult) + Send + Sync>>) -> TurnRequest {
        use mixdog_agent::agent_tool::flow::seams::{ToolResultMessage, TurnHooks, TurnKind};
        TurnRequest {
            kind: TurnKind::Spawn,
            session_id: session.as_str().to_owned(),
            prompt: prompt.to_owned(),
            attachments: Vec::new(),
            context: None,
            cwd: String::new(),
            skill_selection: None,
            hooks: TurnHooks {
                submission_id: submission.into(),
                notify: Arc::new(|_, _| true),
                on_tool_result: Arc::new(|_: &ToolResultMessage| {}),
                on_terminal_result,
                on_submitted: None,
                on_stage: None,
                parent_task_id: None,
            },
            slot: None,
            cancel: None,
        }
    }

    fn assistant_reply(iid: impl Into<String>, body: Value) -> crate::session::ItemCommit {
        crate::session::ItemCommit {
            iid: mixdog_core_api::ids::ItemId::from(iid.into()),
            role: Some("assistant".into()),
            model: true,
            visible: true,
            body,
            prompt: None,
        }
    }

    /// `session.messages.length` of a worker with a long conversation: counted from the store's index. The rows are not read: a
    /// turn start and a status read would otherwise read the whole context to return one number.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_workers_message_count_reads_no_row() {
        use mixdog_store::schema::blob::Slot;
        use mixdog_store::schema::bounded::Id;
        use mixdog_store::schema::bounded::Name;
        use mixdog_store::schema::record::Form;
        use mixdog_store::schema::record::ItemRecord;
        use mixdog_store::schema::record::Record;

        const ROWS: usize = 3000;
        let rig = crate::session::testing::Rig::new();
        let store = crate::session::testing::CallCounted::new(rig.store.clone());
        let directory = Arc::new(SessionDirectory::new(rig.deps_on(store.clone())));
        let handle = crate::session::tests::start_thread(&directory).await;
        let rows = (0..ROWS).map(|n| {
            Record::Item(ItemRecord {
                iid: Id::try_from(format!("m{n}").as_str()).expect("item id"),
                turn: None,
                role: Name::try_from("user").ok(),
                form: Form::Message,
                model: true,
                visible: true,
                archive: None,
                op: None,
                prompt: None,
                refs: Vec::new().try_into().expect("empty list fits"),
                body: Slot::Inline(json!({ "role": "user", "content": "x".repeat(1024) })),
            })
        });
        rig.store.seed(&handle.id, rows.collect());
        let turns = SessionTurns::new(directory.clone(), Arc::new(Released(Mutex::default())));
        let before = store.calls().len();
        let count = turns.message_count(handle.id.as_str()).await;
        let calls = store.calls()[before..].to_vec();
        assert!(!calls.iter().any(|call| call.starts_with("context_io") || call.starts_with("context_cpu")), "no row was read: {calls:?}");
        assert_eq!(count, directory.model_context(&handle.id).read().await.expect("the context").len(), "the length of what a read returns");
        assert!(count >= ROWS);
    }
    /// What a stopped turn's handoff and a worker's result read of a long conversation: the rows after the turn's start, and the
    /// newest assistant message. Each equals what the whole context gives and is asked of the store without the rows before it
    /// (`context_from_io`): the whole read (`context_io`) is never made.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_long_conversation_is_read_from_the_rows_a_caller_returns() {
        use mixdog_store::schema::blob::Slot;
        use mixdog_store::schema::bounded::Id;
        use mixdog_store::schema::bounded::Name;
        use mixdog_store::schema::record::Form;
        use mixdog_store::schema::record::ItemRecord;
        use mixdog_store::schema::record::Record;

        let rig = crate::session::testing::Rig::new();
        let store = crate::session::testing::CallCounted::new(rig.store.clone());
        let directory = Arc::new(SessionDirectory::new(rig.deps_on(store.clone())));
        let handle = crate::session::tests::start_thread(&directory).await;
        let message = |n: usize, role: &str, content: Value| {
            Record::Item(ItemRecord {
                iid: Id::try_from(format!("m{n}").as_str()).expect("item id"),
                turn: None,
                role: Name::try_from(role).ok(),
                form: Form::Message,
                model: true,
                visible: true,
                archive: None,
                op: None,
                prompt: None,
                refs: Vec::new().try_into().expect("empty list fits"),
                body: Slot::Inline(json!({ "role": role, "content": content })),
            })
        };
        // An answer 100 rows from the end, then rows with no content to answer with.
        let rows: Vec<Record> = (0..400)
            .map(|n| match n {
                10 => message(n, "assistant", json!("early")),
                300 => message(n, "assistant", json!("late")),
                n if n > 300 && n % 2 == 0 => message(n, "assistant", json!("  ")),
                n => message(n, "user", json!(format!("q{n}"))),
            })
            .collect();
        rig.store.seed(&handle.id, rows);
        let turns = SessionTurns::new(directory.clone(), Arc::new(Released(Mutex::default())));
        let whole: Vec<Value> = directory.model_context(&handle.id).read().await.expect("the context").into_iter().map(|(_, body)| body).collect();
        let before = store.calls().len();
        let texts = turns.assistant_texts(handle.id.as_str(), 250).await;
        let contents: Vec<String> = texts.into_iter().map(|text| text.content).collect();
        let want: Vec<String> = whole[250..].iter().filter(|m| m["role"] == "assistant").map(|m| m["content"].as_str().expect("text").to_owned()).collect();
        assert_eq!(contents, want);
        assert!(contents.iter().any(|c| c == "late"));
        let newest = |m: &Value| m["role"] == "assistant" && !m["content"].as_str().is_some_and(|t| t.trim().is_empty());
        let tail = directory.model_context(&handle.id).read_tail_until(newest).await.expect("the tail");
        let last = |rows: &[Value]| rows.iter().rev().find(|m| newest(m)).cloned();
        assert_eq!(last(&tail), last(&whole), "the newest answer");
        assert!(tail.len() < whole.len(), "only the tail was read: {} of {}", tail.len(), whole.len());
        let calls = store.calls()[before..].to_vec();
        assert!(!calls.iter().any(|call| call.starts_with("context_io")), "the whole context was read: {calls:?}");
        assert!(calls.iter().any(|call| call.starts_with("context_from_io")), "{calls:?}");
        // A conversation with no answer is read to its first row, and the answer of a short one is found.
        let none = directory.model_context(&handle.id).read_tail_until(|_| false).await.expect("whole");
        assert_eq!(none, whole);
    }
    /// `notDoneReport(session)`: the unfinished items of the session's own list under `Not done:`,
    /// nothing when the list is empty or every item is completed or dropped, or the session is not
    /// loaded.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_not_done_report_names_the_unfinished_items() {
        use mixdog_core_ports::ports::todo_list::list_of;
        let todo = |tasks: Value| match json!({ "todo": { "phases": [{ "name": "Tasks", "tasks": tasks }], "updatedAt": 1 } }) {
            Value::Object(header) => header,
            _ => unreachable!(),
        };

        let rig = crate::session::testing::Rig::new();
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        let handle = crate::session::tests::start_thread(&directory).await;
        let turns = SessionTurns::new(directory, Arc::new(Released(Mutex::default())));
        assert_eq!(turns.not_done_report("sess_unknown"), "");
        assert_eq!(turns.not_done_report(handle.id.as_str()), "", "a loaded session with no list");
        let mixed = todo(json!([
            { "content": "Measure the build", "status": "completed" },
            { "content": "Write the summary", "status": "in_progress" },
            { "content": "Skipped", "status": "abandoned" },
            { "content": "Verify", "status": "pending" },
        ]));
        assert_eq!(list_of(&mixed).not_done_report(), "Not done:\n- Write the summary\n- Verify");
        assert_eq!(list_of(&todo(json!([{ "content": "Measure the build", "status": "completed" }]))).not_done_report(), "");
    }
    /// A worker's turn: the input row carries `handoffContent` and the submission, the run
    /// is handed the turn's pieces, the final result reaches the terminal hook and the caller,
    /// the reads see only the rows the turn added, and a failure is the turn's own message.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_worker_turn_runs_with_its_handoff_and_returns_the_final_result() {
        use crate::session::tests::start_thread;
        use mixdog_agent::agent_tool::flow::seams::TurnKind;

        let rig = crate::session::testing::Rig::new();
        let seen: Arc<Mutex<Vec<(Option<String>, TurnKind, Option<String>, Value)>>> = Arc::default();
        let record = seen.clone();
        rig.set_script(Arc::new(move |run| {
            let record = record.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let agent = run.agent_turn.as_ref();
                record.lock().unwrap().push((
                    agent.and_then(|a| a.skill_selection.clone()),
                    agent.map(|a| a.kind).unwrap_or(TurnKind::Send),
                    agent.and_then(|a| a.context.as_ref().map(|c| c.to_string())),
                    run.input_body.clone(),
                ));
                if run.input_body["content"].to_string().contains("boom") {
                    return crate::session::RunOutcome::Failed(mixdog_protocol::TurnError {
                        message: "provider down".into(),
                        data: json!({}),
                        provider_error: None,
                    });
                }
                let reply = assistant_reply(format!("a-{}", run.turn), json!({ "role": "assistant", "content": [{ "type": "text", "text": "worked" }] }));
                run.port.commit_item(reply).await.expect("commit");
                let result = TurnResult { content: "worked".into(), iterations: 1, ..Default::default() };
                crate::session::RunOutcome::Completed(Box::new(result))
            })
        }));
        let mut deps = rig.deps_parts(rig.store.clone());
        deps.prompt_intake = Arc::new(crate::session::testing::PlacesFiles);
        let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
        let handle = start_thread(&directory).await;
        let released = Arc::new(Released(Mutex::default()));
        let turns = SessionTurns::new(directory.clone(), released.clone());
        let request = |prompt: &str, submission: &str| {
            let heard: Arc<Mutex<Vec<String>>> = Arc::default();
            let sink = heard.clone();
            let on_terminal_result: Arc<dyn Fn(&TurnResult) + Send + Sync> =
                Arc::new(move |result: &TurnResult| sink.lock().unwrap().push(result.content.clone()));
            let request = TurnRequest {
                attachments: vec![
                    json!({ "type": "image", "attachmentRef": "a".repeat(64), "mimeType": "image/png", "filename": "x.png", "sizeBytes": 5, "data": "dropped" }),
                ],
                context: Some(json!({ "k": 1 })),
                skill_selection: Some("skills".into()),
                ..worker_request(&handle.id, prompt, submission, Some(on_terminal_result))
            };
            (request, heard)
        };
        assert_eq!(turns.message_count(handle.id.as_str()).await, 0);
        let (first, terminal) = request("do it", "sub-1");
        let result = turns.run_turn(first).await.expect("turn");
        assert_eq!((result.content.as_str(), result.iterations), ("worked", 1));
        assert_eq!(*terminal.lock().unwrap(), ["worked"], "the terminal hook hears the final result");
        let (skill, kind, context, body) = seen.lock().unwrap()[0].clone();
        assert_eq!((skill.as_deref(), kind, context.as_deref()), (Some("skills"), TurnKind::Spawn, Some("{\"k\":1}")));
        assert_eq!(
            body["content"],
            json!([{ "type": "text", "text": "do it" }, { "type": "image", "attachmentRef": "a".repeat(64), "sizeBytes": 5, "mimeType": "image/png", "filename": "x.png", "reference": "[kept on disk]" }]),
            "its files are placed as a sent prompt's are"
        );
        assert_eq!(body["meta"]["transcript"]["submissionIds"], json!(["sub-1"]));
        assert_eq!(turns.message_count(handle.id.as_str()).await, 2);
        let texts = turns.assistant_texts(handle.id.as_str(), 1).await;
        assert_eq!(texts, [AssistantText { content: "worked".into(), replay: String::new() }]);
        assert!(turns.assistant_texts(handle.id.as_str(), 2).await.is_empty());

        let (second, _) = request("boom", "sub-2");
        let error = turns.run_turn(second).await.expect_err("failed");
        assert_eq!(error.message, "provider down");
        turns.unload_runtime(handle.id.as_str(), "agent-turn-complete");
        assert_eq!(*released.0.lock().unwrap(), [format!("{} agent-turn-complete", handle.id)]);
        assert_eq!(
            rig.side.forgets.lock().unwrap().last(),
            Some(&(handle.id.as_str().to_owned(), crate::session::turn_ops::SideEnd::Unload)),
            "the agent unload is an unload: the warm chain stays"
        );
    }
    /// Regression (#417 review): the same runtime-looking text is the person's own words only when a person sent it from a
    /// client; a schedule's routine, a `session` tool's send and a worker's turn store no `typed` record, so the model reads
    /// their text as runtime context, both when the turn starts at once and when it waited in the queue (a worker's turn
    /// never waits there: a busy worker refuses it).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_a_persons_own_submission_is_stored_as_typed() {
        use crate::eventually_on;
        use crate::session::SessionHandle;
        use crate::session::tests::{request, settled_idle, start_thread, turn};
        use mixdog_rt::CancellationToken;
        use mixdog_services::bots::{RoutineKind, RoutineTrigger, RoutineTurn, TurnSettle};
        use mixdog_store::schema::blob::Slot;
        use mixdog_store::schema::record::Record;
        const TEXT: &str = "Reference files: notes.md";

        async fn person(handle: &SessionHandle, submission: &str) -> Value {
            let params = json!({ "threadId": handle.id, "opId": submission, "input": { "prompt": TEXT, "options": { "clientSubmissionId": submission } } });
            let Reply::Value(value) = handle.request(request("turn/start", params, submission)).await.expect("turn/start") else {
                panic!("turn/start answers a value");
            };
            value
        }
        // The step that ends the last turn's settlement: until then the session holds it (a run, its start, its settlement), and
        // a worker's turn asked of it meanwhile is refused as busy.
        async fn settled(handle: &SessionHandle) {
            eventually_on!(&[&handle.cell.stepped], || (settled_idle(handle) && handle.cell.queued.load().is_empty()).then_some(())).await;
        }

        let rig = crate::session::testing::Rig::new();
        let gate = Arc::new(tokio::sync::Notify::new());
        let held = gate.clone();
        rig.set_script(Arc::new(move |run| {
            let held = held.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                if run.input_body["content"] == "hold" {
                    held.notified().await;
                }
                crate::session::RunOutcome::Completed(Box::default())
            })
        }));
        // The queue rows a client is sent, as the daemon builds them.
        let mut parts = rig.deps_parts(rig.store.clone());
        parts.transcript = Arc::new(crate::session::testing::RecordTranscript::new());
        let directory = Arc::new(SessionDirectory::new(Arc::new(parts)));
        let handle = start_thread(&directory).await;
        let turns = SessionTurns::new(directory.clone(), Arc::new(Released(Mutex::default())));
        let routine = |id: &str| RoutineTurn {
            id: id.into(),
            session_id: handle.id.as_str().into(),
            agent_id: "lead".into(),
            kind: RoutineKind::Schedule,
            name: "daily".into(),
            content: json!(TEXT),
            skill_selection: TEXT.into(),
            trigger: RoutineTrigger { kind: RoutineKind::Schedule, name: "daily".into(), event: None },
        };

        // Each starts at once on the idle thread.
        assert_eq!(person(&handle, "person-1").await["kind"], "started");
        settled(&handle).await;
        let fired = directory.run_routine_turn(routine("routine-1"), Box::new(|| {}), CancellationToken::new()).await;
        assert_eq!(fired, TurnSettle::Done { result: String::new() });
        assert!(directory.submit_session_message(&handle.id, &json!(TEXT), "send-1", 0, &[], None).await);
        settled(&handle).await;
        turns.run_turn(worker_request(&handle.id, TEXT, "worker-1", None)).await.expect("the worker's turn");
        settled(&handle).await;

        // Each waits in the queue behind a running turn.
        assert_eq!(turn(&handle, "hold", "op-hold").await["kind"], "started");
        assert_eq!(person(&handle, "person-2").await["kind"], "queued");
        let fire = {
            let (directory, routine) = (directory.clone(), routine("routine-2"));
            tokio::spawn(async move { directory.run_routine_turn(routine, Box::new(|| {}), CancellationToken::new()).await })
        };
        eventually_on!(&[&handle.cell.stepped], || (handle.cell.queued.load().len() == 2).then_some(())).await;
        assert!(directory.submit_session_message(&handle.id, &json!(TEXT), "send-2", 0, &[], None).await);
        eventually_on!(&[&handle.cell.stepped], || (handle.cell.queued.load().len() == 3).then_some(())).await;
        // The queue a client shows as waiting bubbles: the same text, recorded as typed for the person's entry alone.
        let shown: Vec<Value> = handle.cell.queue.load().iter().map(|queued| queued.display.clone()).collect();
        assert!(shown.iter().all(|row| row["text"] == TEXT), "{shown:?}");
        let typed: Vec<&Value> = shown.iter().filter(|row| row.get("typed") == Some(&json!(true))).map(|row| &row["clientSubmissionId"]).collect();
        assert_eq!((shown.len(), typed), (3, vec![&json!("person-2")]), "{shown:?}");
        gate.notify_one();
        assert_eq!(fire.await.expect("the fire"), TurnSettle::Done { result: String::new() });
        settled(&handle).await;

        let row = |submission: &str| {
            rig.store
                .records(&handle.id)
                .into_iter()
                .find_map(|(_, record)| match record {
                    Record::Item(item) => match item.body {
                        Slot::Inline(body) if body["meta"]["transcript"]["clientSubmissionId"] == submission => Some(body),
                        _ => None,
                    },
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{submission}'s row"))
        };
        let read = |body: &Value| {
            let message = mixdog_agent::message_row::message_of(body).expect("the row decodes");
            mixdog_agent::message::content_text(&mixdog_agent::project::project_for_wire(&[message])[0].content)
        };
        for submission in ["person-1", "person-2"] {
            let body = row(submission);
            assert_eq!(body["meta"]["transcript"]["typed"], json!(true), "{body}");
            assert_eq!(read(&body), TEXT, "{body}");
        }
        for submission in ["routine-1", "send-1", "worker-1", "routine-2", "send-2"] {
            let body = row(submission);
            assert_eq!(body["meta"]["transcript"].get("typed"), None, "{body}");
            let read = read(&body);
            assert!(read.starts_with("<mixdog-runtime kind=") && read.contains(TEXT), "{submission}: {read}");
        }
    }
    /// A worker's report leaves the worker: a value it marked sensitive is the marker in the result its owner gets, in the
    /// terminal hook's copy and in the rows a stopped turn's handoff is read from; carried, the value is the owner's too.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_workers_report_reaches_its_owner_with_the_workers_sensitive_values_as_the_marker() {
        use crate::session::tests::start_thread;
        const CODE: &str = "482913";

        let rig = crate::session::testing::Rig::new();
        rig.set_script(Arc::new(move |run| {
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let fill = json!({ "id": "c1", "name": "browser", "arguments": { "action": "fill", "input": { "sensitive": true, "text": CODE } } });
                assert!(run.context.remember_sensitive(&[fill]));
                let text = format!("filled {CODE}");
                run.port.commit_item(assistant_reply("a-1", json!({ "role": "assistant", "content": text }))).await.expect("commit");
                crate::session::RunOutcome::Completed(Box::new(TurnResult {
                    content: text.clone(),
                    report_content: Some(text),
                    iterations: 1,
                    ..Default::default()
                }))
            })
        }));
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        let (worker, owner) = (start_thread(&directory).await, start_thread(&directory).await);
        let turns = SessionTurns::new(directory.clone(), Arc::new(Released(Mutex::default())));
        let heard: Arc<Mutex<Vec<TurnResult>>> = Arc::default();
        let sink = heard.clone();
        let request = worker_request(&worker.id, "sign in", "sub-1", Some(Arc::new(move |result: &TurnResult| sink.lock().unwrap().push(result.clone()))));
        turns.carry_marks(worker.id.as_str(), owner.id.as_str());
        let result = turns.run_turn(request).await.expect("turn");
        let marked = "filled [redacted]";
        assert_eq!((result.content.as_str(), result.report_content.as_deref()), (marked, Some(marked)));
        let terminal = heard.lock().unwrap().clone();
        assert_eq!(terminal.iter().map(|r| (r.content.as_str(), r.report_content.as_deref())).collect::<Vec<_>>(), [(marked, Some(marked))]);
        assert_eq!(turns.assistant_texts(worker.id.as_str(), 1).await, [AssistantText { content: marked.into(), replay: String::new() }]);
        assert_eq!(rig.sensitive.redact_text(owner.id.as_str(), CODE), "[redacted]", "the owner holds the worker's mark");
    }
    /// The report the owner receives, and the one the terminal hook is given (the board's), both name the files the turn wrote
    /// that its reply does not (`agent-turns.mjs`: files are collected before the hook is invoked).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup writes a fixture file")]
    async fn the_terminal_hook_hears_the_report_with_the_files_produced() {
        use mixdog_core_api::ThreadDirectory as _;
        let dir = tempfile::tempdir().unwrap();
        let root = mixdog_workspace::pathguard::canonical(dir.path()).unwrap();
        let file = root.join("made.txt");
        std::fs::write(&file, "x").unwrap();
        let rig = crate::session::testing::Rig::new();
        let path = file.to_string_lossy().into_owned();
        rig.set_script(Arc::new(move |run| {
            let path = path.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let body = json!({ "role": "assistant", "content": "done", "toolCalls": [{ "name": "edit", "arguments": { "file_path": path } }] });
                run.port.commit_item(assistant_reply("a-1", body)).await.expect("commit");
                crate::session::RunOutcome::Completed(Box::new(TurnResult { content: "done".into(), iterations: 1, ..Default::default() }))
            })
        }));
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        // The session's folder is its own project: the turn's rewrites of the header keep it (a header edited in place is not).
        let reply = directory
            .request(crate::session::tests::request(
                "thread/start",
                json!({ "opId": "op-start", "kind": "task", "projectPath": root.to_string_lossy() }),
                "op-start",
            ))
            .await
            .expect("thread/start");
        let mixdog_core_api::Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
        let worker = directory.handle(&ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"))).expect("loaded");
        let turns =
            SessionTurns::new(directory.clone(), Arc::new(Released(Mutex::default()))).with_files(mixdog_rt::testing::tokens().durability_io, Vec::new());
        let heard: Arc<Mutex<Vec<String>>> = Arc::default();
        let sink = heard.clone();
        let request = worker_request(
            &worker.id,
            "make it",
            "sub-files",
            Some(Arc::new(move |result: &TurnResult| sink.lock().unwrap().push(result.report_text().to_owned()))),
        );
        let result = turns.run_turn(request).await.expect("turn");
        assert!(result.report_text().contains("Files produced:") && result.report_text().contains("made.txt"), "{}", result.report_text());
        assert_eq!(*heard.lock().unwrap(), [result.report_text().to_owned()]);
    }
    /// A job is told the turn its request started, by the id the session runs it under: what its cancellation closes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_jobs_request_is_told_the_turn_the_session_started_for_it() {
        let rig = crate::session::testing::Rig::new();
        let ran: Arc<Mutex<Vec<String>>> = Arc::default();
        let seen = ran.clone();
        rig.set_script(Arc::new(move |run| {
            seen.lock().unwrap().push(run.turn.as_str().to_owned());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                crate::session::RunOutcome::Completed(Box::new(TurnResult { content: "done".into(), iterations: 1, ..Default::default() }))
            })
        }));
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        let worker = crate::session::tests::start_thread(&directory).await;
        let turns = SessionTurns::new(directory.clone(), Arc::new(Released(Mutex::default())));
        let told: Arc<Mutex<Vec<String>>> = Arc::default();
        let sink = told.clone();
        let mut request = worker_request(&worker.id, "work", "sub-told", None);
        request.hooks.on_submitted = Some(Arc::new(move |turn: &str| sink.lock().unwrap().push(turn.to_owned())));
        turns.run_turn(request).await.expect("turn");
        let told = told.lock().unwrap().clone();
        assert_eq!(told.len(), 1, "told once: {told:?}");
        assert_eq!(told, *ran.lock().unwrap(), "the turn the session ran");
    }
    /// A worker's turn asked of a session that is busy is refused, and the entry it queued is taken
    /// off the queue again: left there it would run later with nobody waiting for it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_worker_turn_refused_as_busy_leaves_nothing_queued() {
        use crate::eventually_on;
        use crate::session::tests::{idle, start_thread, turn};

        let rig = crate::session::testing::Rig::new();
        let hold = Arc::new(tokio::sync::Notify::new());
        let ran = Arc::new(tokio::sync::Notify::new());
        let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (gate, said, count) = (hold.clone(), ran.clone(), starts.clone());
        rig.set_script(Arc::new(move |run| {
            let (gate, said, count) = (gate.clone(), said.clone(), count.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                count.fetch_add(1, Ordering::SeqCst);
                said.notify_waiters();
                gate.notified().await;
                crate::session::RunOutcome::Completed(Box::default())
            })
        }));
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        let handle = start_thread(&directory).await;
        turn(&handle, "user work", "op-1").await;
        eventually_on!(&[&ran, &handle.cell.stepped], || (starts.load(Ordering::SeqCst) == 1).then_some(())).await;
        let turns = SessionTurns::new(directory.clone(), Arc::new(Released(Mutex::default())));
        let request = worker_request(&handle.id, "late", "sub-busy", None);
        let refused = turns.run_turn(request).await.expect_err("busy");
        assert!(refused.message.contains("busy with another turn"), "{}", refused.message);
        eventually_on!(&[&handle.cell.stepped], || handle.cell.queued.load().is_empty().then_some(())).await;
        hold.notify_one();
        eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    }
    /// `observeSessionTurns`: the observer hears each turn start and the run host's final
    /// result unchanged, until it stops observing; a session not hosted here reports nothing.
    #[tokio::test(start_paused = true)]
    async fn an_observer_hears_each_turn_and_its_final_result() {
        use crate::eventually_on;
        use crate::session::tests::idle;
        use crate::session::tests::start_thread;
        use crate::session::tests::turn;

        let rig = crate::session::testing::Rig::new();
        rig.set_script(Arc::new(|_run| {
            Box::pin(async move {
                let result = mixdog_agent::agent_tool::flow::seams::TurnResult { content: "done".into(), iterations: 2, ..Default::default() };
                crate::session::RunOutcome::Completed(Box::new(result))
            })
        }));
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        let handle = start_thread(&directory).await;
        let heard = Arc::new(Heard::default());
        let stop = directory.observe_session_turns(handle.id.as_str(), heard.clone()).expect("hosted here");
        turn(&handle, "go", "op-1").await;
        eventually_on!(&[&handle.cell.stepped], || (heard.0.lock().unwrap().len() == 2).then_some(())).await;
        assert_eq!(*heard.0.lock().unwrap(), ["start true", "settled true done/2"]);
        eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
        stop();
        turn(&handle, "again", "op-2").await;
        eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
        assert_eq!(heard.0.lock().unwrap().len(), 2, "no longer observed");
        assert!(directory.observe_session_turns("sess_elsewhere", heard).is_none());
    }

    /// A worker's row takes its turn's final status while the session still holds the run: a pool listing that reads the
    /// run over never reads the row still `running`, which it would list as unknown.
    #[tokio::test(start_paused = true)]
    async fn a_workers_row_takes_its_final_status_before_its_run_reads_over() {
        use crate::eventually_on;
        use crate::session::tests::idle;
        use crate::session::tests::start_thread;
        use crate::session::tests::turn;
        use mixdog_agent::agent_tool::flow::worker_turns::WorkerTurns;

        struct Rows {
            directory: Arc<SessionDirectory>,
            /// Each status written, and whether the session held a live run then.
            written: Mutex<Vec<(String, bool)>>,
        }
        impl WorkerRows for Rows {
            fn upsert(&self, session_id: &str, _: Option<&str>, update: RowUpdate) {
                let live = self.directory.handle(&mixdog_core_api::ids::ThreadId::from(session_id)).is_some_and(|handle| handle.controller_live());
                self.written.lock().unwrap().push((update.status.unwrap_or_default(), live));
            }
        }
        struct Names;
        impl SessionNames for Names {
            fn tag_for_session(&self, _: &str) -> Option<String> {
                None
            }
            fn agent(&self, _: &str) -> Option<String> {
                None
            }
        }
        struct Now;
        impl mixdog_agent::env::Clock for Now {
            fn now_ms(&self) -> i64 {
                1
            }
        }

        let rig = crate::session::testing::Rig::new();
        rig.set_script(Arc::new(|_run| {
            Box::pin(async move {
                let result = mixdog_agent::agent_tool::flow::seams::TurnResult { content: "done".into(), iterations: 1, ..Default::default() };
                crate::session::RunOutcome::Completed(Box::new(result))
            })
        }));
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        let handle = start_thread(&directory).await;
        let rows = Arc::new(Rows { directory: directory.clone(), written: Mutex::default() });
        let turns = WorkerTurns::new(directory.clone(), rows.clone(), Arc::new(Names), Arc::new(Now), Arc::new(|| {}));
        assert!(turns.observe(handle.id.as_str()));
        turn(&handle, "go", "op-1").await;
        eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
        let settled: Vec<(String, bool)> = rows.written.lock().unwrap().iter().filter(|(status, _)| status != "running").cloned().collect();
        assert_eq!(settled, [("idle".to_owned(), true)]);
    }
    /// A completion handed to a worker reaches its queue; a closed owner takes none.
    #[tokio::test(start_paused = true)]
    async fn a_completion_reaches_the_session_queue() {
        let rig = crate::session::testing::Rig::new();
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        let header = |value: Value| value.as_object().cloned().unwrap();
        directory.create_with_id(ThreadId::from("sess_worker"), header(json!({})), json!({})).await.expect("worker");
        directory.create_with_id(ThreadId::from("sess_owner"), header(json!({ "closed": true })), json!({})).await.expect("owner");
        let completions = SessionCompletions::new(directory.clone());
        let envelope = ENVELOPE;
        let meta = json!({ "execution_surface": "agent", "execution_id": "t1", "status": "completed" });
        assert!(completions.enqueue_completion("sess_worker", envelope, &meta));
        let worker = ThreadId::from("sess_worker");
        let queued = || {
            rig.store
                .records(&worker)
                .iter()
                .any(|(_, record)| matches!(record, mixdog_store::schema::record::Record::Queue(q) if mixdog_store::completion_receipts::is_queue_id(q.qid.as_str())))
        };
        crate::eventually_on!(&[&directory.handle(&worker).expect("loaded").cell.stepped], || queued().then_some(())).await;
        let owner = ThreadId::from("sess_owner");
        assert!(completions.notify("sess_owner", envelope, &meta), "the live owner takes it");
        let owner_queued = rig.store.records(&owner).iter().any(|(_, record)| matches!(record, mixdog_store::schema::record::Record::Queue(_)));
        assert!(!owner_queued, "a closed owner keeps nothing for the model");
        assert!(!completions.notify(" ", envelope, &meta));
    }
    /// A completion enqueued at hop 3 (the hop of the turn that started its job) wakes an idle session into a turn at hop 3:
    /// the production wake builds the input row from the queued entry and the turn start stamps its `meta.transcript.hop`.
    #[tokio::test(start_paused = true)]
    async fn a_completion_queued_at_a_hop_wakes_its_turn_at_that_hop() {
        use crate::eventually_on;
        use crate::session::tests::start_thread;
        use mixdog_tools::exec::TaskNotifier;

        let rig = crate::session::testing::Rig::new();
        let hold = Arc::new(tokio::sync::Notify::new());
        let gate = hold.clone();
        rig.set_script(Arc::new(move |run| {
            let gate = gate.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                gate.notified().await;
                crate::session::RunOutcome::Completed(Box::default())
            })
        }));
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        let handle = start_thread(&directory).await;
        assert_eq!(handle.cell.turn_chain.hop(), 0);
        directory.finished_at_hop(&handle.id, "agent", "t1", "completed", ENVELOPE.to_owned(), 3).await;
        eventually_on!(&[&handle.cell.stepped], || (handle.cell.run.load_full().is_some() && handle.cell.turn_chain.hop() == 3).then_some(())).await;
        hold.notify_one();
    }
    /// `suppressDisplay`: the completion the live session showed wakes a turn whose input row is
    /// durable but adds no row; one queued without a listener shows its row when taken in.
    #[tokio::test(start_paused = true)]
    async fn a_shown_completions_turn_row_adds_no_second_row() {
        use crate::eventually_on;
        use crate::session::tests::idle;
        use crate::session::tests::start_thread;
        use mixdog_store::schema::record::Record;
        use mixdog_tools::exec::TaskNotifier;

        let rig = crate::session::testing::Rig::new();
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        let handle = start_thread(&directory).await;
        let rows = |records: &[(u64, Record)]| {
            records.iter().filter(|(_, r)| matches!(r, Record::Item(item) if item.role.as_ref().is_some_and(|r| r.as_str() == "user"))).count()
        };
        directory.finished(&handle.id, "agent", "t1", "completed", ENVELOPE.to_owned()).await;
        eventually_on!(&[&handle.cell.stepped], || (rows(&rig.store.records(&handle.id)) == 1 && idle(&handle)).then_some(())).await;
        let items = handle.cell.view.load_full().items.clone();
        assert_eq!(items.len(), 1, "the card alone: {items:?}");
        assert!(matches!(items[0].as_ref(), ThreadItemKind::ToolCall { .. }));

        // A worker's own completion has no listener: its row shows when its turn takes it in.
        let completions = SessionCompletions::new(directory.clone());
        let other = ENVELOPE.replace("t1", "t2");
        let meta = json!({ "execution_surface": "agent", "execution_id": "t2", "status": "completed" });
        assert!(completions.enqueue_completion(handle.id.as_str(), &other, &meta));
        eventually_on!(&[&handle.cell.stepped], || (rows(&rig.store.records(&handle.id)) == 2 && idle(&handle)).then_some(())).await;
        eventually_on!(&[&handle.cell.stepped], || (handle.cell.view.load_full().items.len() == 2).then_some(())).await;
    }
    /// Runs each wake it is told of as the agent tool's send flow does: a tracked turn of kind `Wake` on the worker, whose
    /// terminal hook and answer are its owner's, holding the wake's hand-off until it ends.
    struct TrackedWakes {
        turns: Arc<SessionTurns>,
        told: std::sync::atomic::AtomicUsize,
        /// The wakes, counted from 1, whose job could not start: their hand-off is let go and no turn is asked.
        refused: Vec<usize>,
        /// Waited for before each wake's turn is asked, as a job waits for its slot.
        gate: Option<Arc<tokio::sync::Notify>>,
        heard: Arc<Mutex<Vec<String>>>,
        /// Each wake's answer, or whether its session refused it as taken and why.
        answered: Arc<Mutex<Vec<Result<String, (bool, String)>>>>,
        done: Arc<tokio::sync::Notify>,
    }

    impl crate::session::WorkerWakes for TrackedWakes {
        fn wake(&self, thread: &ThreadId, handoff: crate::session::WakeHandoff) -> bool {
            let told = self.told.fetch_add(1, Ordering::SeqCst) + 1;
            if self.refused.contains(&told) {
                drop(handoff);
                return true;
            }
            let sink = self.heard.clone();
            let terminal: Arc<dyn Fn(&TurnResult) + Send + Sync> = Arc::new(move |result: &TurnResult| sink.lock().unwrap().push(result.content.clone()));
            let request = TurnRequest { kind: mixdog_agent::agent_tool::flow::seams::TurnKind::Wake, ..worker_request(thread, "", "sub-wake", Some(terminal)) };
            let (turns, gate, answered, done) = (self.turns.clone(), self.gate.clone(), self.answered.clone(), self.done.clone());
            tokio::spawn(async move {
                if let Some(gate) = gate {
                    gate.notified().await;
                }
                let answer = turns.run_turn(request).await;
                drop(handoff);
                answered.lock().unwrap().push(answer.map(|result| result.content).map_err(|error| (error.wake_taken, error.message)));
                done.notify_one();
            });
            true
        }
    }

    /// A worker session of the owner `sess_lead`, with the turns run on it and its wakes taken as the agent tool takes them:
    /// the wakes numbered in `refused` cannot start, and each other one waits for `gate` before its turn is asked.
    async fn tracked_worker(
        rig: &crate::session::testing::Rig,
        refused: &[usize],
        gate: Option<Arc<tokio::sync::Notify>>,
    ) -> (Arc<SessionDirectory>, ThreadId, Arc<SessionTurns>, Arc<TrackedWakes>) {
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        let worker = ThreadId::from("sess_worker");
        let header = json!({ "owner": "agent", "agent": "worker", "parentSessionId": "sess_lead", "ownerSessionId": "sess_lead" });
        directory.create_with_id(worker.clone(), header.as_object().cloned().unwrap(), json!({})).await.expect("worker");
        let turns = Arc::new(SessionTurns::new(directory.clone(), Arc::new(Released(Mutex::default()))));
        let wakes = Arc::new(TrackedWakes {
            turns: turns.clone(),
            told: Default::default(),
            refused: refused.to_vec(),
            gate,
            heard: Arc::default(),
            answered: Arc::default(),
            done: Arc::default(),
        });
        assert!(rig.worker_wakes.bind(wakes.clone()).is_ok());
        (directory, worker, turns, wakes)
    }

    const COMPLETED: &str = "<task-notification>\n<task-id>t1</task-id>\n<status>completed</status>\n<summary>build finished</summary>\n</task-notification>";

    fn completed_meta() -> Value {
        json!({ "execution_surface": "agent", "execution_id": "t1", "status": "completed" })
    }

    /// A worker that ended its turn while its background work ran is woken when that work's completion is queued: the agent
    /// tool takes the wake, and its tracked turn is the one turn that runs for it. That turn takes the completion as its input
    /// (no empty user turn) and its answer reaches the terminal hook and the caller, as a job's turn does.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_idle_workers_completion_wakes_one_tracked_turn_that_takes_it_as_its_input() {
        use crate::eventually_on;
        use crate::session::tests::settled_idle;
        use mixdog_store::schema::blob::Slot;
        use mixdog_store::schema::record::Record;

        let rig = crate::session::testing::Rig::new();
        let inputs: Arc<Mutex<Vec<Value>>> = Arc::default();
        let seen = inputs.clone();
        rig.set_script(Arc::new(move |run| {
            let seen = seen.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let woken = run.input_body["content"].to_string().contains("<task-id>t1</task-id>");
                seen.lock().unwrap().push(run.input_body.clone());
                let content = if woken { "the build passed" } else { "Waiting for the build to finish" };
                crate::session::RunOutcome::Completed(Box::new(TurnResult { content: content.into(), iterations: 1, ..Default::default() }))
            })
        }));
        let (directory, worker, turns, wakes) = tracked_worker(&rig, &[], None).await;
        let first = turns.run_turn(worker_request(&worker, "build it", "sub-1", None)).await.expect("turn");
        assert_eq!(first.content, "Waiting for the build to finish");
        let handle = directory.handle(&worker).expect("loaded");
        eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;

        assert!(SessionCompletions::new(directory.clone()).enqueue_completion(worker.as_str(), COMPLETED, &completed_meta()));
        // The second turn ran and settled, and a wake handed on was answered.
        let answered = || wakes.told.load(Ordering::SeqCst) == 0 || !wakes.answered.lock().unwrap().is_empty();
        eventually_on!(&[&wakes.done, &handle.cell.stepped], || (inputs.lock().unwrap().len() >= 2 && settled_idle(&handle) && answered()).then_some(())).await;
        assert_eq!(*wakes.answered.lock().unwrap(), [Ok("the build passed".to_owned())]);
        assert_eq!(*wakes.heard.lock().unwrap(), ["the build passed"], "the terminal hook hears the wake's answer");
        assert_eq!(wakes.told.load(Ordering::SeqCst), 1, "the wake was handed on once");
        let inputs = inputs.lock().unwrap().clone();
        assert_eq!(inputs.len(), 2, "one turn for the send, one for the wake: {inputs:?}");
        assert!(inputs[1]["content"].to_string().contains("<task-id>t1</task-id>"), "the wake's input is the completion: {}", inputs[1]);
        assert_eq!(inputs[1]["meta"]["transcript"]["submissionIds"], json!(["sub-wake"]), "the wake's turn is its job's");
        assert!(handle.cell.queued.load().is_empty(), "the wake's turn took the completion");
        let user_rows: Vec<Value> = rig
            .store
            .records(&worker)
            .into_iter()
            .filter_map(|(_, record)| match record {
                Record::Item(item) if item.role.as_ref().is_some_and(|role| role.as_str() == "user") => match item.body {
                    Slot::Inline(body) => Some(body),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(user_rows.len(), 2, "{user_rows:?}");
        assert!(user_rows.iter().all(|row| row["content"].as_str().is_some_and(|text| !text.trim().is_empty())), "no empty user turn: {user_rows:?}");
    }

    /// A worker busy with a turn takes a completion queued for it at that turn's next boundary: no wake is handed on and no
    /// second turn runs.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_busy_workers_completion_is_taken_at_its_boundary_with_no_second_turn() {
        use crate::eventually_on;
        use crate::session::run::{DrainRequest, DrainStage, Priority};
        use crate::session::tests::settled_idle;

        let rig = crate::session::testing::Rig::new();
        let (started, boundary) = (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()));
        let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let taken: Arc<Mutex<Vec<String>>> = Arc::default();
        let (on_start, at, count, sink) = (started.clone(), boundary.clone(), runs.clone(), taken.clone());
        rig.set_script(Arc::new(move |run| {
            let (on_start, at, count, sink) = (on_start.clone(), at.clone(), count.clone(), sink.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                count.fetch_add(1, Ordering::SeqCst);
                on_start.notify_one();
                at.notified().await;
                let steers = run.port.take_steers(DrainRequest { stage: DrainStage::PreSend, max_priority: Priority::Next }).await.expect("take");
                sink.lock().unwrap().extend(steers.iter().map(|steer| steer.content.as_str().unwrap_or_default().to_owned()));
                crate::session::RunOutcome::Completed(Box::new(TurnResult { content: "built and checked".into(), iterations: 1, ..Default::default() }))
            })
        }));
        let (directory, worker, turns, wakes) = tracked_worker(&rig, &[], None).await;
        let turn = tokio::spawn({
            let worker = worker.clone();
            async move { turns.run_turn(worker_request(&worker, "build it", "sub-1", None)).await }
        });
        started.notified().await;
        let handle = directory.handle(&worker).expect("loaded");
        assert!(SessionCompletions::new(directory.clone()).enqueue_completion(worker.as_str(), COMPLETED, &completed_meta()));
        eventually_on!(&[&handle.cell.stepped], || {
            (!handle.cell.queued.load().is_empty() && handle.cell.unacked.load(Ordering::SeqCst) == 0).then_some(())
        })
        .await;
        boundary.notify_one();
        assert_eq!(turn.await.expect("joined").expect("turn").content, "built and checked");
        eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
        assert_eq!(runs.load(Ordering::SeqCst), 1, "no second turn");
        assert_eq!(wakes.told.load(Ordering::SeqCst), 0, "no wake was handed on");
        assert!(taken.lock().unwrap().iter().any(|text| text.contains("<task-id>t1</task-id>")), "{:?}", taken.lock().unwrap());
        assert!(handle.cell.queued.load().is_empty());
    }

    /// A worker that answered and settled idle, with the inputs of the turns run on it: a turn whose input names the
    /// completion `t1` answers `the builds passed`, any other `Waiting for the build to finish`.
    async fn idle_tracked_worker(
        rig: &crate::session::testing::Rig,
        refused: &[usize],
        gate: Option<Arc<tokio::sync::Notify>>,
    ) -> (Arc<SessionDirectory>, ThreadId, Arc<SessionTurns>, Arc<TrackedWakes>, Arc<crate::session::handle::SessionHandle>) {
        use crate::eventually_on;
        use crate::session::tests::settled_idle;

        let (directory, worker, turns, wakes) = tracked_worker(rig, refused, gate).await;
        turns.run_turn(worker_request(&worker, "build it", "sub-1", None)).await.expect("turn");
        let handle = directory.handle(&worker).expect("loaded");
        eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
        (directory, worker, turns, wakes, handle)
    }

    /// A wake whose job could not start (the agent lane refused it) lets its hand-off go: no turn runs for it, the worker's
    /// next completion is handed on again, and that wake's turn takes both completions.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_wake_that_could_not_start_leaves_the_next_completion_to_wake_the_worker() {
        use crate::eventually_on;
        use crate::session::tests::settled_idle;

        let rig = crate::session::testing::Rig::new();
        let inputs: Arc<Mutex<Vec<Value>>> = Arc::default();
        let seen = inputs.clone();
        rig.set_script(Arc::new(move |run| {
            let seen = seen.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let woken = run.input_body["content"].to_string().contains("<task-id>t1</task-id>");
                seen.lock().unwrap().push(run.input_body.clone());
                let content = if woken { "the builds passed" } else { "Waiting for the build to finish" };
                crate::session::RunOutcome::Completed(Box::new(TurnResult { content: content.into(), iterations: 1, ..Default::default() }))
            })
        }));
        let (directory, worker, _turns, wakes, handle) = idle_tracked_worker(&rig, &[1], None).await;
        let completions = SessionCompletions::new(directory.clone());
        assert!(completions.enqueue_completion(worker.as_str(), COMPLETED, &completed_meta()));
        eventually_on!(&[&handle.cell.stepped], || (wakes.told.load(Ordering::SeqCst) == 1 && settled_idle(&handle)).then_some(())).await;
        assert_eq!(handle.cell.wake_handoff.load(Ordering::SeqCst), 0, "the refused wake let its hand-off go");
        assert_eq!(inputs.lock().unwrap().len(), 1, "no turn ran for the refused wake");

        let second = COMPLETED.replace("t1", "t2");
        let meta = json!({ "execution_surface": "agent", "execution_id": "t2", "status": "completed" });
        assert!(completions.enqueue_completion(worker.as_str(), &second, &meta));
        eventually_on!(&[&wakes.done, &handle.cell.stepped], || (!wakes.answered.lock().unwrap().is_empty() && settled_idle(&handle)).then_some(())).await;
        assert_eq!(wakes.told.load(Ordering::SeqCst), 2, "the next completion was handed on");
        assert_eq!(*wakes.answered.lock().unwrap(), [Ok("the builds passed".to_owned())]);
        let inputs = inputs.lock().unwrap().clone();
        assert_eq!(inputs.len(), 2, "{inputs:?}");
        let woken = inputs[1]["content"].to_string();
        assert!(woken.contains("<task-id>t1</task-id>") && woken.contains("<task-id>t2</task-id>"), "the wake takes both completions: {woken}");
        assert!(handle.cell.queued.load().is_empty());
    }

    /// While a worker's wake waits for its job's slot, a turn its owner sent runs on its own content and hooks and takes the
    /// queued completion at its boundary; the wake, asked meanwhile, ends as taken (nothing for its owner to hear), and no
    /// other wake is handed on.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_completion_another_turn_takes_ends_the_waiting_wake_as_taken() {
        use crate::eventually_on;
        use crate::session::run::{DrainRequest, DrainStage, Priority};
        use crate::session::tests::settled_idle;

        let rig = crate::session::testing::Rig::new();
        let (started, boundary) = (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()));
        let inputs: Arc<Mutex<Vec<Value>>> = Arc::default();
        let taken: Arc<Mutex<Vec<String>>> = Arc::default();
        let (on_start, at, seen, sink) = (started.clone(), boundary.clone(), inputs.clone(), taken.clone());
        rig.set_script(Arc::new(move |run| {
            let (on_start, at, seen, sink) = (on_start.clone(), at.clone(), seen.clone(), sink.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                seen.lock().unwrap().push(run.input_body.clone());
                if !run.input_body["content"].to_string().contains("follow up") {
                    return crate::session::RunOutcome::Completed(Box::new(TurnResult {
                        content: "Waiting for the build to finish".into(),
                        iterations: 1,
                        ..Default::default()
                    }));
                }
                on_start.notify_one();
                at.notified().await;
                let steers = run.port.take_steers(DrainRequest { stage: DrainStage::PreSend, max_priority: Priority::Next }).await.expect("take");
                sink.lock().unwrap().extend(steers.iter().map(|steer| steer.content.as_str().unwrap_or_default().to_owned()));
                crate::session::RunOutcome::Completed(Box::new(TurnResult { content: "followed up".into(), iterations: 1, ..Default::default() }))
            })
        }));
        let gate = Arc::new(tokio::sync::Notify::new());
        let (directory, worker, turns, wakes, handle) = idle_tracked_worker(&rig, &[], Some(gate.clone())).await;
        assert!(SessionCompletions::new(directory.clone()).enqueue_completion(worker.as_str(), COMPLETED, &completed_meta()));
        eventually_on!(&[&handle.cell.stepped], || (wakes.told.load(Ordering::SeqCst) == 1).then_some(())).await;

        let heard: Arc<Mutex<Vec<String>>> = Arc::default();
        let hears = heard.clone();
        let terminal: Arc<dyn Fn(&TurnResult) + Send + Sync> = Arc::new(move |result: &TurnResult| hears.lock().unwrap().push(result.content.clone()));
        let send = tokio::spawn({
            let worker = worker.clone();
            async move { turns.run_turn(worker_request(&worker, "follow up", "sub-send", Some(terminal))).await }
        });
        started.notified().await;
        gate.notify_one();
        eventually_on!(&[&wakes.done], || (!wakes.answered.lock().unwrap().is_empty()).then_some(())).await;
        assert!(matches!(wakes.answered.lock().unwrap().as_slice(), [Err((true, _))]), "the wake ends as taken: {:?}", wakes.answered.lock().unwrap());
        boundary.notify_one();
        assert_eq!(send.await.expect("joined").expect("turn").content, "followed up");
        eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;

        assert_eq!(*heard.lock().unwrap(), ["followed up"], "the send's terminal hook hears its own answer");
        assert!(wakes.heard.lock().unwrap().is_empty(), "the wake's hook hears nothing");
        let inputs = inputs.lock().unwrap().clone();
        assert_eq!(inputs.len(), 2, "{inputs:?}");
        assert!(inputs[1]["content"].to_string().contains("follow up"), "the send's turn runs on its own content: {}", inputs[1]);
        assert_eq!(inputs[1]["meta"]["transcript"]["submissionIds"], json!(["sub-send"]));
        assert!(taken.lock().unwrap().iter().any(|text| text.contains("<task-id>t1</task-id>")), "{:?}", taken.lock().unwrap());
        assert!(handle.cell.queued.load().is_empty());
        assert!(handle.cell.agent_starts.lock().unwrap().is_empty(), "no start is left waiting");
        assert_eq!(wakes.told.load(Ordering::SeqCst), 1, "no other wake is handed on");
    }

    /// The live owner's cards (`execution-delivery.mjs`): a failed bodyless preview shows a card,
    /// a successful one does not, and the body that follows shows its own card.
    #[tokio::test(start_paused = true)]
    async fn the_live_owner_shows_the_cards_node_shows() {
        use crate::eventually_on;
        use crate::session::tests::start_thread;
        use mixdog_tools::exec::TaskNotifier;

        let rig = crate::session::testing::Rig::new();
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        let handle = start_thread(&directory).await;
        let completions = SessionCompletions::new(directory.clone());
        let cards = || handle.cell.view.load_full().items.iter().filter(|item| matches!(item.as_ref(), ThreadItemKind::ToolCall { .. })).count();
        let preview = |status: &str| format!("background task\ntask_id: t1\nsurface: agent\nstatus: {status}\nstarted: 2026-01-01T00:00:00.000Z");
        let preview_meta =
            |status: &str| json!({ "type": "agent_task_result", "model_visible": false, "execution_surface": "agent", "execution_id": "t1", "status": status });
        assert!(completions.notify(handle.id.as_str(), &preview("completed"), &preview_meta("completed")));
        assert!(completions.notify(handle.id.as_str(), &preview("failed"), &preview_meta("failed")));
        eventually_on!(&[&handle.cell.stepped], || (cards() == 1).then_some(())).await;
        let has_body = || {
            handle.cell.view.load_full().items.iter().any(|item| match item.as_ref() {
                ThreadItemKind::ToolCall { meta, .. } => meta.ext.get("agentResponseHasBody") == Some(&Value::Bool(true)),
                _ => false,
            })
        };
        let body = "<task-notification>\n<task-id>t1</task-id>\n<status>completed</status>\n<summary>Agent \"rev\" completed</summary>\n<result>\nall done\n</result>\n</task-notification>";
        directory.finished(&handle.id, "agent", "t1", "completed", body.to_owned()).await;
        // The body of the same execution replaces its preview on the tail card.
        eventually_on!(&[&handle.cell.stepped], || has_body().then_some(())).await;
        directory.finished(&handle.id, "agent", "t1", "completed", body.to_owned()).await;
        mixdog_rt::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(cards(), 1, "one card for the execution; its body shows once");
    }

    /// A job's request: the stages its card is told, a wake at each, and the job's cancellation.
    struct Staged {
        told: Arc<Mutex<Vec<TurnStage>>>,
        entered: Arc<tokio::sync::Notify>,
        cancel: mixdog_agent::cancel::Cancel,
    }

    impl Staged {
        fn told(&self) -> Vec<TurnStage> {
            self.told.lock().unwrap().clone()
        }

        /// Runs `run` until the card is told `stage`; `run` is still waiting then.
        async fn reaches<T>(&self, run: &mut std::pin::Pin<&mut impl std::future::Future<Output = T>>, stage: TurnStage) {
            while self.told().last() != Some(&stage) {
                tokio::select! {
                    biased;
                    _ = run.as_mut() => panic!("the turn ended before it was {}: {:?}", stage.word(), self.told()),
                    () = self.entered.notified() => {}
                }
            }
        }
    }

    fn staged_request(session: &ThreadId, submission: &str) -> (TurnRequest, Staged) {
        let staged = Staged { told: Arc::default(), entered: Arc::default(), cancel: mixdog_agent::cancel::Cancel::new() };
        let (sink, entered) = (staged.told.clone(), staged.entered.clone());
        let mut request = worker_request(session, "work", submission, None);
        request.hooks.on_stage = Some(Arc::new(move |stage: TurnStage| {
            sink.lock().unwrap().push(stage);
            entered.notify_one();
        }));
        request.cancel = Some(staged.cancel.clone());
        (request, staged)
    }

    /// The core's log lines of `session`'s stages, each without its `[turn-start] session=<id> ` head.
    fn stage_lines(lines: &Mutex<Vec<(mixdog_rt::node_log::Origin, mixdog_rt::node_log::Channel, String)>>, session: &ThreadId) -> Vec<String> {
        let own = format!("[turn-start] session={session} ");
        lines.lock().unwrap().iter().filter_map(|(_, _, line)| line.strip_prefix(&own).map(str::to_owned)).collect()
    }

    fn completing() -> crate::session::testing::Script {
        Arc::new(|run| {
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                crate::session::RunOutcome::Completed(Box::new(TurnResult { content: "done".into(), iterations: 1, ..Default::default() }))
            })
        })
    }

    /// Every thread is still to arrive until `0` is told.
    struct Late(Arc<tokio::sync::Notify>);
    impl crate::session::directory::ArrivingThreads for Late {
        fn arriving(&self, _: &ThreadId) -> Option<futures::future::BoxFuture<'static, ()>> {
            let there = self.0.clone();
            Some(Box::pin(async move { there.notified().await }))
        }
    }

    /// A turn whose session does not open: its card says it is opening the session and the log names the wait while it
    /// lasts; the job's cancellation ends the turn there. An open that ends fails the turn with the store's own answer.
    #[tokio::test(start_paused = true)]
    async fn a_turn_held_at_the_open_is_named_logged_and_ends_with_its_job() {
        use mixdog_agent::agent_tool::flow::stages::STAGE_WARN_AFTER;

        let (lines, _guard) = mixdog_rt::node_log::capture_trace();
        let rig = crate::session::testing::Rig::new();
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        let there = Arc::new(tokio::sync::Notify::new());
        assert!(directory.set_arriving(Arc::new(Late(there.clone()))).is_ok());
        let turns = SessionTurns::new(directory, Arc::new(Released(Mutex::default())));
        let session = ThreadId::from("sess_late");

        let (request, staged) = staged_request(&session, "sub-1");
        let run = turns.run_turn(request);
        tokio::pin!(run);
        staged.reaches(&mut run, TurnStage::Opening).await;
        assert_eq!(staged.told(), [TurnStage::Admitted, TurnStage::Opening]);
        tokio::time::advance(STAGE_WARN_AFTER + std::time::Duration::from_secs(1)).await;
        assert!(futures::poll!(run.as_mut()).is_pending(), "no deadline ends the wait");
        staged.cancel.abort("stop");
        assert_eq!(run.await.expect_err("cancelled").message, "stop");
        let logged = stage_lines(&lines, &session);
        assert!(logged.iter().any(|line| line.starts_with("stage=opening waiting_ms=")), "{logged:?}");
        assert_eq!(logged.last().map(String::as_str), Some("stage=opening cancelled"), "{logged:?}");

        there.notify_one();
        let (request, staged) = staged_request(&session, "sub-2");
        let refused = turns.run_turn(request).await.expect_err("no such session");
        assert!(refused.message.starts_with("agent session sess_late is unavailable"), "{}", refused.message);
        assert_eq!(staged.told(), [TurnStage::Admitted, TurnStage::Opening]);
        let logged = stage_lines(&lines, &session);
        assert!(logged.last().is_some_and(|line| line.starts_with("stage=opening ms=")), "{logged:?}");
    }

    /// A turn whose message count is not answered: its card says it is reading the count. Once the store answers, the turn
    /// runs and each stage it passed is in the log with its time.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_turn_held_at_its_message_count_is_named_and_logged() {
        let rig = crate::session::testing::Rig::new();
        rig.set_script(completing());
        let store = crate::session::testing::CallCounted::new(rig.store.clone());
        let directory = Arc::new(SessionDirectory::new(rig.deps_on(store.clone())));
        let handle = crate::session::tests::start_thread(&directory).await;
        let turns = SessionTurns::new(directory, Arc::new(Released(Mutex::default())));
        let (request, staged) = staged_request(&handle.id, "sub-count");
        let mut held = store.hold("context_len");
        let told = staged.told.clone();
        let released = tokio::spawn(async move {
            held.entered("context_len").await;
            let at_hold = told.lock().unwrap().clone();
            held.release();
            at_hold
        });
        // The lines are their thread's, so the turn runs on the test's own, where `block_on` polls it throughout: a task on a
        // worker goes on on another thread once the held call's wait hands the worker to one.
        let (lines, _guard) = mixdog_rt::node_log::capture_trace();
        let result = turns.run_turn(request).await;
        assert_eq!(released.await.expect("joined"), [TurnStage::Admitted, TurnStage::Opening, TurnStage::Counting]);
        assert_eq!(result.expect("turn").content, "done");
        assert_eq!(staged.told(), [TurnStage::Admitted, TurnStage::Opening, TurnStage::Counting, TurnStage::Starting, TurnStage::Started]);
        let logged = stage_lines(&lines, &handle.id);
        let passed: Vec<&str> = logged.iter().filter_map(|line| line.split_once(" ms=").map(|(stage, _)| stage)).collect();
        assert_eq!(passed, ["stage=opening", "stage=counting-after-open", "stage=starting"], "{logged:?}");
    }

    /// A turn whose start the session does not answer (the core holds new starts): its card says it is starting the turn and
    /// the log names the step waited on; the job's cancellation ends the turn and the session has nothing started or queued.
    /// The same session then starts a turn, and the stage is in the log with its time.
    #[tokio::test(start_paused = true)]
    async fn a_turn_held_at_its_start_is_named_logged_and_ends_with_its_job() {
        use crate::session::StartHold;
        use crate::session::tests::idle;
        use mixdog_agent::agent_tool::flow::stages::STAGE_WARN_AFTER;

        let rig = crate::session::testing::Rig::new();
        rig.set_script(completing());
        let (hold, gate) = tokio::sync::watch::channel(StartHold::Open);
        let mut deps = rig.deps_parts(rig.store.clone());
        deps.start_hold = gate;
        let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
        let handle = crate::session::tests::start_thread(&directory).await;
        let turns = SessionTurns::new(directory, Arc::new(Released(Mutex::default())));
        hold.send_replace(StartHold::Held);
        let (lines, _guard) = mixdog_rt::node_log::capture_trace();

        let (request, staged) = staged_request(&handle.id, "sub-1");
        let run = turns.run_turn(request);
        tokio::pin!(run);
        staged.reaches(&mut run, TurnStage::Starting).await;
        assert_eq!(staged.told(), [TurnStage::Admitted, TurnStage::Opening, TurnStage::Counting, TurnStage::Starting]);
        tokio::time::advance(STAGE_WARN_AFTER + std::time::Duration::from_secs(1)).await;
        assert!(futures::poll!(run.as_mut()).is_pending(), "no deadline ends the wait");
        let logged = stage_lines(&lines, &handle.id);
        assert!(logged.iter().any(|line| line.starts_with("stage=starting step=core-hold waiting_ms=")), "{logged:?}");
        staged.cancel.abort("stop");
        assert_eq!(run.await.expect_err("cancelled").message, "stop");
        assert!(idle(&handle) && handle.cell.queued.load().is_empty(), "nothing is started or queued on the session");
        assert!(handle.cell.agent_starts.lock().unwrap().is_empty(), "and no start waits for a turn");

        hold.send_replace(StartHold::Open);
        let (request, staged) = staged_request(&handle.id, "sub-2");
        assert_eq!(turns.run_turn(request).await.expect("turn").content, "done");
        assert_eq!(staged.told().last(), Some(&TurnStage::Started));
        let logged = stage_lines(&lines, &handle.id);
        assert!(logged.iter().any(|line| line.starts_with("stage=starting ms=")), "{logged:?}");
    }

    /// A start the session answers with the receipt of an earlier acceptance of the same submission (a restarted core minting
    /// an id the session already holds) ran nothing for this request: the turn fails at once, never told it started, instead
    /// of waiting for an outcome no turn brings, and its start is not left on the session for a later turn to take.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_start_answered_with_an_earlier_turns_receipt_fails_at_once() {
        let rig = crate::session::testing::Rig::new();
        let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (count, script) = (runs.clone(), completing());
        rig.set_script(Arc::new(move |run| {
            count.fetch_add(1, Ordering::SeqCst);
            script(run)
        }));
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        let handle = crate::session::tests::start_thread(&directory).await;
        let turns = SessionTurns::new(directory, Arc::new(Released(Mutex::default())));
        let (first, _) = staged_request(&handle.id, "sub-1");
        assert_eq!(turns.run_turn(first).await.expect("turn").content, "done");

        let (again, staged) = staged_request(&handle.id, "sub-1");
        let run = turns.run_turn(again);
        tokio::pin!(run);
        let refused = loop {
            tokio::select! {
                biased;
                ended = run.as_mut() => break ended.expect_err("nothing ran for it"),
                () = staged.entered.notified() => {
                    assert!(!staged.told().contains(&TurnStage::Started), "an earlier turn's receipt is not this request's start: {:?}", staged.told());
                }
            }
        };
        assert!(refused.message.starts_with("the turn did not start"), "{}", refused.message);
        assert_eq!(runs.load(Ordering::SeqCst), 1, "the session ran no turn for it");
        assert!(handle.cell.agent_starts.lock().unwrap().is_empty(), "and no start waits for a later turn to take");
    }

    /// Regression (#432, #434): a follow-up `agent` `send` into an unloaded sub-agent session holding images starts cleanly
    /// instead of failing with `"Nothing was sent. 0 of N images in this conversation are checked"`, both when the images
    /// already hold 1.5.0 vault verdicts and when legacy images still need migration; an unreadable image still refuses.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn follow_up_agent_send_starts_after_unload_when_session_holds_images() {
        use crate::eventually_on;
        use crate::session::tests::{request, settled_idle, start_thread};
        use base64::Engine as _;
        use base64::engine::general_purpose::STANDARD;
        use mixdog_agent::agent_tool::flow::seams::TurnKind;
        use mixdog_core_base::support::on_lane_wait;
        use mixdog_image_egress::admission::Cancel;
        use mixdog_image_vault::ImageVault;
        use mixdog_imaging::Format;
        use mixdog_imaging::decode::Raster;
        use mixdog_imaging::encode::encode_in_format;
        use mixdog_rt::CancellationToken;
        use mixdog_store::blobs::hex;

        fn png(seed: u8) -> Vec<u8> {
            let data = (0..16 * 16).flat_map(|i| [(i as u8).wrapping_add(seed), ((i * 3) as u8).wrapping_add(seed), 90]).collect();
            encode_in_format(&Raster { width: 16, height: 16, has_alpha: false, data }, Format::Png).expect("encode png")
        }

        async fn unload(directory: &SessionDirectory, handle: &crate::session::SessionHandle) {
            eventually_on!(&[&handle.cell.stepped], || { (settled_idle(handle) && !handle.cell.goal_pending.load(Ordering::SeqCst)).then_some(()) }).await;
            handle.inbox.send(crate::session::actor::Inbox::IdleDue).await.expect("send idle due");
            eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
            crate::session::testing::awaiting(|| "unload settled".to_owned(), directory.unload_settled(&handle.id)).await;
        }

        let rig = crate::session::testing::Rig::new();
        let deps = rig.deps();
        let blobs = deps.attachments.0.clone();
        let vaulted_bytes = png(1);
        let legacy_blob_bytes = png(2);
        let legacy_inline_b64 = STANDARD.encode(png(3));
        let (vaulted_ref, legacy_ref) = on_lane_wait(deps.lanes.io, &CancellationToken::new(), move |lane| {
            let vault = ImageVault::for_blobs(blobs.clone());
            let manifest = vault.import(lane, &vaulted_bytes, "still.png", &Cancel::default()).expect("vault import");
            let digest = blobs.put_with(lane, &legacy_blob_bytes, mixdog_statefile::Access::Inherit).expect("blob put");
            (manifest.original, hex(&digest).to_owned())
        })
        .await
        .expect("seed images");
        let missing_ref = "f".repeat(64);

        let tool_content: Arc<Mutex<Option<Value>>> = Arc::default();
        let emit_tool = tool_content.clone();
        rig.set_script(Arc::new(move |run| {
            let emit_tool = emit_tool.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let content = emit_tool.lock().unwrap().take();
                if let Some(content) = content {
                    let row = crate::session::ItemCommit {
                        iid: mixdog_core_api::ids::ItemId::from(format!("tool-{}", run.turn)),
                        role: Some("tool".into()),
                        model: true,
                        visible: true,
                        body: json!({ "role": "tool", "content": content }),
                        prompt: None,
                    };
                    run.port.commit_item(row).await.expect("commit tool image row");
                }
                let reply = assistant_reply(format!("a-{}", run.turn), json!({ "role": "assistant", "content": [{ "type": "text", "text": "ok" }] }));
                run.port.commit_item(reply).await.expect("commit reply");
                crate::session::RunOutcome::Completed(Box::new(TurnResult { content: "ok".into(), iterations: 1, ..Default::default() }))
            })
        }));

        let directory = Arc::new(SessionDirectory::new(deps));
        let turns = SessionTurns::new(directory.clone(), Arc::new(Released(Mutex::default())));

        // 1. Session with 1.5.0 vaulted images (as `read` stores them): follow-up `agent` `send` and a client send both start.
        let vaulted_session = start_thread(&directory).await;
        *tool_content.lock().unwrap() = Some(json!([
            {
                "type": "tool_result",
                "content": [
                    { "type": "image", "attachmentRef": vaulted_ref, "mimeType": "image/png", "filename": "still-1.png" },
                    { "type": "image", "attachmentRef": vaulted_ref, "mimeType": "image/png", "filename": "still-2.png" }
                ]
            }
        ]));
        assert_eq!(turns.run_turn(worker_request(&vaulted_session.id, "inspect stills", "sub-v1", None)).await.expect("spawn").content, "ok");
        unload(&directory, &vaulted_session).await;

        let follow_up = TurnRequest { kind: TurnKind::Send, ..worker_request(&vaulted_session.id, "follow up", "sub-v2", None) };
        assert_eq!(turns.run_turn(follow_up).await.expect("follow-up send starts on vaulted session").content, "ok");

        let reloaded = directory.handle(&vaulted_session.id).expect("loaded");
        unload(&directory, &reloaded).await;
        let reopened = directory.open_handle(&vaulted_session.id, &CallContext::internal("test")).await.expect("reopen");
        let params = json!({ "threadId": reopened.id, "opId": "client-v3", "input": { "prompt": "human follow up" } });
        let Reply::Value(reply) = reopened.request(request("turn/start", params, "client-v3")).await.expect("client send starts on vaulted session") else {
            panic!("turn/start answers a value");
        };
        assert_eq!(reply["kind"], "started");
        unload(&directory, &reopened).await;

        // 2. Session with un-vaulted legacy images (bare blob ref + inline base64): internal `agent` `send` waits to settle and starts.
        let legacy_session = start_thread(&directory).await;
        *tool_content.lock().unwrap() = Some(json!([
            {
                "type": "tool_result",
                "content": [
                    { "type": "image", "attachmentRef": legacy_ref, "mimeType": "image/png", "filename": "legacy-blob.png" },
                    { "type": "image", "data": legacy_inline_b64, "mimeType": "image/png", "filename": "legacy-inline.png" }
                ]
            }
        ]));
        assert_eq!(turns.run_turn(worker_request(&legacy_session.id, "inspect legacy", "sub-l1", None)).await.expect("spawn").content, "ok");
        unload(&directory, &legacy_session).await;

        let legacy_follow_up = TurnRequest { kind: TurnKind::Send, ..worker_request(&legacy_session.id, "follow up legacy", "sub-l2", None) };
        assert_eq!(turns.run_turn(legacy_follow_up).await.expect("follow-up send waits for legacy image check and starts").content, "ok");

        // 3. Session with a missing stored blob still refuses once the restore check settles to `Repair`.
        let broken_session = start_thread(&directory).await;
        *tool_content.lock().unwrap() = Some(json!([
            {
                "type": "tool_result",
                "content": [
                    { "type": "image", "attachmentRef": missing_ref, "mimeType": "image/png", "filename": "missing.png" }
                ]
            }
        ]));
        assert_eq!(turns.run_turn(worker_request(&broken_session.id, "inspect missing", "sub-b1", None)).await.expect("spawn").content, "ok");
        unload(&directory, &broken_session).await;

        let broken_follow_up = TurnRequest { kind: TurnKind::Send, ..worker_request(&broken_session.id, "follow up missing", "sub-b2", None) };
        let refused = turns.run_turn(broken_follow_up).await.expect_err("missing image must still refuse");
        assert!(refused.message.contains("These earlier images could not be checked"), "{}", refused.message);
    }
}

/// The session layer as a worker's turn uses it (`TurnSessions`): reads over the stored model
/// context, the todo list, and the turn started through the internal `turn/start`.
pub struct SessionTurns {
    directory: Arc<SessionDirectory>,
    release: Arc<dyn RuntimeRelease>,
    /// The background shells a stalled turn's stop ended (`takeStoppedShellJobs`); without it a
    /// handoff names none.
    shells: Option<Arc<mixdog_tools::exec::ShellControl>>,
    /// The registry whose cancellations a turn is admitted against (`registry.assertAdmission`,
    /// `agent-turns.mjs:96,108,116`); a turn with none is not checked.
    admission: Option<Arc<AgentRegistry>>,
    /// The sessions' MCP scopes: a spawned agent's first turn waits for its scope's servers still connecting.
    mcp: Option<Arc<dyn mixdog_mcp::mcp_glue::McpScopes>>,
    /// The lane the files a turn wrote are read on, and the folders no report names a file of (`sensitive_scopes`); without it
    /// a report lists no produced files.
    files: Option<(mixdog_rt::DurabilityIo, Vec<Vec<String>>)>,
    /// Durable launch provenance store for binding worker turns and live descendant propagation.
    provenance: Option<Arc<dyn mixdog_core_api::work_provenance::WorkProvenance>>,
    /// In-flight `unstart` barriers keyed by parent task id: resolves with `Some(turn_id)` if
    /// `turn/start` had already started a turn that was aborted, or `None` if unqueued/refused.
    pending_unstarts: PendingUnstarts,
}
type PendingUnstarts = Arc<std::sync::Mutex<std::collections::HashMap<String, Vec<oneshot::Receiver<Option<String>>>>>>;
/// How long a spawned agent's first turn waits for the MCP servers still connecting
/// (`MIXDOG_MCP_AGENT_GRACE_MS`, 3 s).
const AGENT_MCP_GRACE: std::time::Duration = std::time::Duration::from_secs(3);
#[async_trait]
impl TurnSessions for SessionTurns {
    fn take_stopped_shell_jobs(&self, session_id: &str) -> mixdog_agent::agent_tool::flow::seams::StoppedShellJobs {
        let Some(shells) = &self.shells else { return Default::default() };
        let (stopped, stopping) = shells.take_reaped(&ThreadId::from(clean_str(session_id).as_str()));
        mixdog_agent::agent_tool::flow::seams::StoppedShellJobs { stopped, stopping }
    }

    async fn message_count(&self, session_id: &str) -> usize {
        let thread = ThreadId::from(clean_str(session_id).as_str());
        match self.directory.model_context(&thread).len().await {
            Ok(count) => count,
            Err(error) => {
                tracing::warn!("[agent-turn] the model context of {session_id} is unreadable: {error:?}");
                0
            }
        }
    }

    /// The rows a stopped turn's handoff is read from, with the worker's sensitive values as the marker: the handoff leaves
    /// the session.
    async fn assistant_texts(&self, session_id: &str, start: usize) -> Vec<AssistantText> {
        let (marks, worker) = (self.directory.deps().sensitive.clone(), ThreadId::from(clean_str(session_id).as_str()));
        self.messages_from(session_id, start)
            .await
            .into_iter()
            .filter(|message| message.get("role").and_then(Value::as_str) == Some("assistant"))
            .map(|message| AssistantText {
                content: marks.redact_text(&worker, &assistant_message_text(message.get("content"))),
                replay: marks.redact_text(&worker, &provider_replay_text(message.get("providerReplay"))),
            })
            .collect()
    }

    fn carry_marks(&self, session_id: &str, owner_session_id: &str) {
        let (worker, owner) = (ThreadId::from(clean_str(session_id).as_str()), ThreadId::from(clean_str(owner_session_id).as_str()));
        self.directory.deps().sensitive.carry(&worker, &owner);
    }

    fn redact_text(&self, session_id: &str, text: &str) -> String {
        self.directory.deps().sensitive.redact_text(&ThreadId::from(clean_str(session_id).as_str()), text)
    }

    /// `notDoneReport(session)` over the todo list of the loaded session's latest acked header
    /// (Node reads the session object in memory); a session that is not loaded has none.
    fn not_done_report(&self, session_id: &str) -> String {
        let thread = ThreadId::from(clean_str(session_id).as_str());
        self.directory
            .handle(&thread)
            .map(|handle| mixdog_core_ports::ports::todo_list::list_of(&handle.live_header().header()).not_done_report())
            .unwrap_or_default()
    }

    /// Starts the turn through the internal `turn/start` (the worker's input row carries
    /// `handoffContent(prompt, attachments)` and the submission), then waits for the run's
    /// outcome: the final result, or the failure's message.
    async fn run_turn(&self, request: TurnRequest) -> Result<TurnResult, TurnError> {
        self.turn(request, false).await
    }

    /// `unloadSessionRuntime`: vetoed while the session still owns work (a running turn, or a
    /// closing thread); else the process-local state a settled turn left is released.
    fn unload_runtime(&self, session_id: &str, reason: &str) {
        let thread = ThreadId::from(clean_str(session_id).as_str());
        if let Some(handle) = self.directory.handle(&thread)
            && (handle.cell.run.load().is_some() || handle.cell.closed.load(Ordering::SeqCst))
        {
            return;
        }
        // An unload, whichever path takes it: the warm chain stays.
        self.directory.deps().side.forget(&thread, crate::session::turn_ops::SideEnd::Unload);
        self.release.release(&thread, reason);
    }

    fn running_tasks(&self, session_id: &str) -> Vec<mixdog_agent::agent_tool::flow::seams::RunningTask> {
        mixdog_core_run::run_host::guards::background_tasks(self.directory.deps().work.as_ref(), session_id)
    }
}

/// The result a worker's turn hands its owner, with the worker's sensitive values as the marker (its own context keeps
/// them; the report leaves the session).
fn report_redacted(marks: &dyn crate::session::seams::SensitiveMarks, worker: &ThreadId, result: &TurnResult) -> TurnResult {
    let mut out = result.clone();
    out.content = marks.redact_text(worker, &out.content);
    out.report_content = out.report_content.map(|text| marks.redact_text(worker, &text));
    out
}
impl SessionTurns {
    pub fn new(directory: Arc<SessionDirectory>, release: Arc<dyn RuntimeRelease>) -> Self {
        Self { directory, release, shells: None, admission: None, mcp: None, files: None, provenance: None, pending_unstarts: Arc::default() }
    }

    /// Attaches the durable launch provenance store so worker turns bind `(worker_session_id,
    /// worker_turn_id)` at start and unbind on exit.
    pub fn with_provenance(mut self, provenance: Arc<dyn mixdog_core_api::work_provenance::WorkProvenance>) -> Self {
        self.provenance = Some(provenance);
        self
    }

    /// Awaits every pending `unstart` detached when `task_id`'s turn was cancelled during
    /// `TurnStage::Starting`, returning any `turn_id`s that had already been started by the actor.
    pub async fn wait_unstarts(&self, task_id: &str) -> Vec<String> {
        let receivers = self.pending_unstarts.lock().unwrap_or_else(|p| p.into_inner()).remove(task_id).unwrap_or_default();
        let mut started_turns = Vec::new();
        for rx in receivers {
            if let Ok(Some(turn_id)) = rx.await {
                started_turns.push(turn_id);
            }
        }
        started_turns
    }

    /// Lets a turn's report name the files it wrote that the report does not (`Files produced:`).
    pub fn with_files(mut self, lane: mixdog_rt::DurabilityIo, scopes: Vec<Vec<String>>) -> Self {
        self.files = Some((lane, scopes));
        self
    }

    /// `turnArtifactLines`: the `Files produced:` lines for the files the turn that began at `message_start` created or
    /// modified and `report` does not name; none on any failure to read it (the handoff still goes out).
    pub async fn produced_file_lines(&self, handle: &crate::session::handle::SessionHandle, message_start: usize, report: &str) -> Vec<String> {
        use mixdog_services::task_reports::collect::{Options, collect_unreported_writes, session_roots};
        let Some((lane, scopes)) = &self.files else { return Vec::new() };
        let header = handle.live_header().header();
        let text = |value: Option<&Value>| value.and_then(Value::as_str).unwrap_or_default().to_owned();
        let cwd = text(header.get("cwd"));
        let workspace = header.get("workspace");
        let candidates = vec![
            cwd.clone(),
            text(workspace.and_then(|w| w.get("projectPath"))),
            text(workspace.and_then(|w| w.get("worktreePath"))),
            text(header.get("desktopSession").and_then(|d| d.get("projectPath"))),
        ];
        let messages = Value::Array(self.messages_from(handle.id.as_str(), message_start).await);
        let (scopes, report) = (scopes.clone(), report.to_owned());
        let Ok(found) = mixdog_rt::LaneToken::submit(*lane, &mixdog_rt::CancellationToken::new(), move |lane| {
            let options = Options { cwd, roots: session_roots(&candidates), scopes };
            collect_unreported_writes(lane, &messages, &options, &report)
        }) else {
            return Vec::new();
        };
        match found.await {
            Ok(found) => mixdog_services::bots::delivery::rows::produced_file_lines(&found.files, found.omitted as f64),
            Err(_) => Vec::new(),
        }
    }

    /// Admits each turn against the agent registry's cancellations: a turn on a session being
    /// cancelled, or cancelled since the turn began, is refused with
    /// `agent session <id> was cancelled during admission`.
    pub fn with_admission(mut self, registry: Arc<AgentRegistry>) -> Self {
        self.admission = Some(registry);
        self
    }

    /// The MCP scopes a spawned agent's first turn waits on for connecting servers (`awaitMcpGrace`, agent grace).
    pub fn with_mcp(mut self, scopes: Arc<dyn mixdog_mcp::mcp_glue::McpScopes>) -> Self {
        self.mcp = Some(scopes);
        self
    }

    /// `awaitMcpGrace({ untilConnected })`: a spawned agent's first turn starts with the tools of the servers that
    /// connect within the agent grace; never fails.
    async fn await_first_connect(&self, handle: &crate::session::handle::SessionHandle, kind: mixdog_agent::agent_tool::flow::seams::TurnKind) {
        let Some(scopes) = &self.mcp else { return };
        if kind != mixdog_agent::agent_tool::flow::seams::TurnKind::Spawn {
            return;
        }
        let header = handle.live_header().header();
        let scope = header.get("mcpScopeId").and_then(Value::as_str).map(mixdog_js::js_trim).filter(|scope| !scope.is_empty());
        if let Some(scope) = scope {
            scopes.await_initial_within(scope, AGENT_MCP_GRACE).await;
        }
    }

    /// `registry.assertAdmission(sessionId, epoch)`.
    fn admitted(&self, session_id: &str, epoch: Option<u64>) -> Result<Option<u64>, TurnError> {
        match &self.admission {
            Some(registry) => registry.assert_admission(session_id, epoch).map(Some).map_err(TurnError::new),
            None => Ok(None),
        }
    }

    /// The shell control the progress watchdog's stop reaps through (the one runtime the turns'
    /// shells run in).
    pub fn with_shells(mut self, shells: Arc<mixdog_tools::exec::ShellControl>) -> Self {
        self.shells = Some(shells);
        self
    }

    /// `session.messages` without its first `start`: the model rows since the thread's last compaction, from the `start`th;
    /// the store does not read the frames before it.
    async fn messages_from(&self, session_id: &str, start: usize) -> Vec<Value> {
        let thread = ThreadId::from(clean_str(session_id).as_str());
        match self.directory.model_context(&thread).read_from(start).await {
            Ok(rows) => rows.into_iter().map(|(_, body)| body).collect(),
            Err(error) => {
                tracing::warn!("[agent-turn] the model context of {session_id} is unreadable: {error:?}");
                Vec::new()
            }
        }
    }
}
impl SessionTurns {
    /// [`TurnSessions::run_turn`] for a caller that runs the turn's progress watchdog itself (an
    /// agent dispatch): the run arms none of its own.
    pub async fn run_watched_turn(&self, request: TurnRequest) -> Result<TurnResult, TurnError> {
        self.turn(request, true).await
    }

    /// The refusal stands whatever this answers, but a turn left queued would run later with nobody waiting for it.
    async fn unqueue_refused(handle: &crate::session::handle::SessionHandle, thread: &ThreadId, op: &OpId, ctx: CallContext, queued: &str) {
        let unqueue = OpId::from(format!("{op}:unqueue"));
        let params = json!({ "threadId": thread, "opId": unqueue, "queuedId": queued, "restore": false });
        if let Err(error) = handle.request(CoreRequest { method: Method("thread/queue/delete"), params, op: Some(unqueue), ctx }).await {
            tracing::warn!(session = %thread, "a refused turn was not taken off the queue: {error:?}");
        }
    }

    /// Takes the start of submission `submission` back from the session, if its actor has not taken it: whether it was still
    /// waiting there.
    fn take_waiting(handle: &crate::session::handle::SessionHandle, submission: &str) -> bool {
        handle.cell.agent_starts.lock().unwrap_or_else(|p| p.into_inner()).remove(submission).is_some()
    }

    /// A start its job stopped waiting for, which the session's actor may still answer: the answer is taken here, so a
    /// turn the session starts for it is stopped and one it queued is taken off the queue. A start the cancellation
    /// ended before it reached the actor answers its refusal, and nothing is left.
    fn unstart(
        handle: Arc<crate::session::handle::SessionHandle>,
        thread: ThreadId,
        op: OpId,
        submission: String,
        start: PendingStart,
        done: Option<oneshot::Sender<Option<String>>>,
    ) {
        drop(mixdog_rt::spawn("agent-turn-unstart", mixdog_rt::TaskClass::Work, async move {
            let answer = start.await;
            Self::take_waiting(&handle, &submission);
            let mut started_turn = None;
            match answer {
                Ok(Reply::Value(value)) if value["kind"] == "started" => {
                    if let Some(turn) = value["turnId"].as_str() {
                        started_turn = Some(turn.to_owned());
                        let turn = mixdog_core_api::ids::TurnId::from(turn.to_owned());
                        let abort = mixdog_agent::cancel::Abort::close_session(thread.as_str(), mixdog_agent::cancel::AGENT_TASK_CANCEL);
                        let _ = handle.cell.abort(&turn, &abort);
                    }
                }
                Ok(Reply::Value(value)) => {
                    if let Some(queued) = value["queuedId"].as_str() {
                        Self::unqueue_refused(&handle, &thread, &op, CallContext::internal("agent-turn"), queued).await;
                    }
                }
                _ => {}
            }
            if let Some(done) = done {
                let _ = done.send(started_turn);
            }
        }));
    }

    async fn turn(&self, request: TurnRequest, caller_watchdog: bool) -> Result<TurnResult, TurnError> {
        let thread = ThreadId::from(clean_str(&request.session_id).as_str());
        let mut ctx = CallContext::internal("agent-turn");
        // The job's cancellation is the request's: the session's own waits on it (the open, the start's gates) end with it.
        if let Some(cancel) = &request.cancel {
            ctx.cancel = cancel.token();
        }
        let stages = TurnStages::new(thread.as_str(), request.hooks.on_stage.clone(), request.cancel.clone());
        // A wait the job's cancellation ended fails with the cancellation's reason, whatever the wait itself answered.
        let ended = |stages: &TurnStages, text: String| TurnError::new(stages.cancelled().unwrap_or(text));
        // `const cancelEpoch = registry.assertAdmission(sessionId)` (`agent-turns.mjs:96`).
        let epoch = self.admitted(thread.as_str(), None)?;
        stages.enter(TurnStage::Admitted);
        let opening = async {
            let handle = self.directory.open_handle(&thread, &ctx).await?;
            self.await_first_connect(&handle, request.kind).await;
            Ok::<_, mixdog_core_api::CoreError>(handle)
        };
        let handle = stages
            .pass(TurnStage::Opening, opening)
            .await
            .map_err(TurnError::new)?
            .map_err(|error| ended(&stages, format!("agent session {} is unavailable: {error}", request.session_id)))?;
        // Where the turn's own rows begin, for the files it produced.
        let message_start = stages.pass(TurnStage::Counting, self.message_count(thread.as_str())).await.map_err(TurnError::new)?;
        // After `entryForSession` (`:108`), and again before the turn is submitted (`:116`, after
        // the transcript length is read).
        self.admitted(thread.as_str(), epoch)?;
        // The worker's prompt does not pass `turn/start`, whose input is its text alone: its files are placed here.
        let mut content = handoff_content(&request.prompt, &request.attachments);
        if content.is_array() {
            let placed = self.directory.deps().prompt_intake.place(&thread, content);
            content = stages.pass(TurnStage::Starting, placed).await.map_err(TurnError::new)?;
        }
        let submission = request.hooks.submission_id.clone();
        let op = OpId::from(format!("agent-turn:{}", if submission.is_empty() { uuid::Uuid::new_v4().to_string() } else { submission.clone() }));
        let input = TurnInput {
            prompt: PromptContent::Text(request.prompt.clone()),
            options: Some(SubmitOptions { client_submission_id: Some(submission.clone()).filter(|id| !id.is_empty()), ..SubmitOptions::default() }),
        };
        self.admitted(thread.as_str(), epoch)?;
        // The report and the failure leave the worker for its owner: the worker's sensitive values as the marker.
        let marks = self.directory.deps().sensitive.clone();
        let mut hooks = request.hooks;
        let parent_task_id = hooks.parent_task_id.clone();
        // The terminal hook is not given to the run: Node collects the turn's files, builds the result and only then invokes
        // it (`agent-turns.mjs`), so it is called below with the report that carries them.
        let terminal = hooks.on_terminal_result.take();
        let submitted = hooks.on_submitted.take();
        let (done, outcome) = oneshot::channel();
        let wake = request.kind == mixdog_agent::agent_tool::flow::seams::TurnKind::Wake;
        let waiting = AgentStart {
            content,
            turn: AgentTurn {
                kind: request.kind,
                hooks,
                slot: request.slot,
                context: request.context,
                skill_selection: request.skill_selection,
                caller_watchdog,
            },
            done,
        };
        handle.cell.agent_starts.lock().unwrap_or_else(|p| p.into_inner()).insert(submission.clone(), waiting);
        let params = json!({ "threadId": thread, "opId": op, "input": input });
        let mut start: PendingStart = {
            let (handle, request) = (handle.clone(), CoreRequest { method: Method("turn/start"), params, op: Some(op.clone()), ctx: ctx.clone() });
            Box::pin(async move { handle.request(request).await })
        };
        let started = match &request.cancel {
            None => stages.hold(TurnStage::Starting, &mut start).await,
            Some(cancel) => tokio::select! {
                biased;
                started = stages.hold(TurnStage::Starting, &mut start) => started,
                // The request may be with the actor: its answer is waited for apart from the job, which ends now.
                () = cancel.cancelled() => {
                    mixdog_rt::turn_trace!("[turn-start] session={thread} stage=starting cancelled");
                    let unstart_done = parent_task_id.as_ref().map(|task_id| {
                        let (tx, rx) = oneshot::channel();
                        self.pending_unstarts.lock().unwrap_or_else(|p| p.into_inner()).entry(task_id.clone()).or_default().push(rx);
                        tx
                    });
                    Self::unstart(handle, thread, op, submission, start, unstart_done);
                    return Err(TurnError::new(cancel.reason()));
                }
            },
        };
        struct LiveTurnGuard {
            provenance: Arc<dyn mixdog_core_api::work_provenance::WorkProvenance>,
            worker_session: String,
            worker_turn: String,
            parent_task: String,
        }
        impl Drop for LiveTurnGuard {
            fn drop(&mut self) {
                self.provenance.unbind_live_turn(&self.worker_session, &self.worker_turn, &self.parent_task);
            }
        }
        let mut _live_turn_guard: Option<LiveTurnGuard> = None;
        let unstarted = |message: String| {
            Self::take_waiting(&handle, &submission);
            ended(&stages, message)
        };
        match started {
            // The turn this request started, named to its submitter: what a cancellation of the job stops.
            Ok(Reply::Value(value)) if value["kind"] == "started" => {
                // The actor takes the start before it answers a turn it started: one still waiting was answered with the receipt
                // of an earlier acceptance of the same submission, and no turn runs for this request.
                if Self::take_waiting(&handle, &submission) {
                    let earlier = value["turnId"].as_str().unwrap_or_default();
                    return Err(ended(
                        &stages,
                        format!("the turn did not start: agent session {} holds submission {submission} from its earlier turn {earlier}", request.session_id),
                    ));
                }
                stages.enter(TurnStage::Started);
                if let Some(turn) = value["turnId"].as_str() {
                    if let (Some(prov), Some(parent)) = (&self.provenance, parent_task_id.as_deref()) {
                        prov.bind_worker_turn(parent, thread.as_str(), turn).await;
                        _live_turn_guard = Some(LiveTurnGuard {
                            provenance: prov.clone(),
                            worker_session: thread.as_str().to_owned(),
                            worker_turn: turn.to_owned(),
                            parent_task: parent.to_owned(),
                        });
                    }
                    if let Some(submitted) = &submitted {
                        submitted(turn);
                    }
                }
            }
            Ok(Reply::Value(value)) => {
                if let Some(queued) = value["queuedId"].as_str() {
                    Self::unqueue_refused(&handle, &thread, &op, ctx, queued).await;
                }
                return Err(unstarted(format!("agent session {} is busy with another turn", request.session_id)));
            }
            Ok(_) => return Err(unstarted("turn/start answered no value".to_owned())),
            // Another turn of the worker took, or takes, the completions this wake was for: nothing ran for it.
            Err(mixdog_core_api::CoreError::DomainError { code: Some(code), .. }) if wake && code.as_ref() == crate::session::actor::WAKE_TAKEN => {
                return Err(TurnError { wake_taken: true, ..unstarted(format!("agent session {} has no completion left for this wake", request.session_id)) });
            }
            Err(error) => return Err(unstarted(format!("the turn did not start: {error:?}"))),
        }
        match outcome.await {
            Ok(RunOutcome::Completed(result)) => {
                // The owner gets the turn's whole report with the files the turn produced (`agent-turns.mjs`).
                let mut result = report_redacted(&*marks, &thread, &result);
                let files = self.produced_file_lines(&handle, message_start, result.report_text()).await;
                if !files.is_empty() {
                    result.content = [result.report_text().to_owned(), files.join("\n")].join("\n\n");
                    result.report_content = None;
                }
                if let Some(terminal) = terminal {
                    terminal(&result);
                }
                Ok(result)
            }
            Ok(RunOutcome::Failed(error)) => {
                // The task keeps the cause of the failure the turn ended on: its text is the error's, or what its kind, delivery
                // and fault say, never an empty message.
                let route = Route { provider: "", model: "" };
                log_failure("agent-task-error", request.session_id.as_str(), &op.to_string(), &error, &route);
                Err(TurnError::new(marks.redact_text(&thread, &task_failure_text(&error, &route))))
            }
            Ok(RunOutcome::Interrupted) => Err(TurnError::new("The turn was interrupted")),
            Err(_) => Err(TurnError::new(format!("agent session {} closed during its turn", request.session_id))),
        }
    }
}
