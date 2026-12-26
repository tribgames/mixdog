//! The spawn and send flows over a scripted world: a contact agent may not hand work to itself, cancelling and closing an agent
//! closes its worker sessions and jobs, a spawn's report names what its todo list leaves undone, and a hop completes its job.
#![allow(clippy::disallowed_methods)]

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use futures::future::BoxFuture;
use mixdog_agent::agent_tool::board::CancelNotice;
use mixdog_agent::agent_tool::board::JobBoard;
use mixdog_agent::agent_tool::board::JobMeta;
use mixdog_agent::agent_tool::dispatch::{CloseParts, cancel_agent_tree, close_resolved};
use mixdog_agent::agent_tool::error_text::PlainErrorText;
use mixdog_agent::agent_tool::error_text::PresentedErrorText;
use mixdog_agent::agent_tool::flow::handoff::handoff_content;
use mixdog_agent::agent_tool::flow::job_starter::JobStarter;
use mixdog_agent::agent_tool::flow::job_starter::StartContext;
use mixdog_agent::agent_tool::flow::seams::*;
use mixdog_agent::agent_tool::flow::send::SendFlowImpl;
use mixdog_agent::agent_tool::flow::spawn::SpawnFlowImpl;
use mixdog_agent::agent_tool::flow::worker_turns::Claim;
use mixdog_agent::agent_tool::flow::worker_turns::TurnOwner;
use mixdog_agent::agent_tool::flow::world::Created;
use mixdog_agent::agent_tool::flow::world::Delegation;
use mixdog_agent::agent_tool::flow::world::SendWorld;
use mixdog_agent::agent_tool::flow::world::SpawnAdmission;
use mixdog_agent::agent_tool::flow::world::SpawnContext;
use mixdog_agent::agent_tool::flow::world::SpawnWorld;
use mixdog_agent::agent_tool::host::*;
use mixdog_agent::agent_tool::model_select::ListOptions as ModelListOptions;
use mixdog_agent::agent_tool::model_select::ModelCatalog;
use mixdog_agent::agent_tool::model_select::ModelRow;
use mixdog_agent::agent_tool::scope::Scope;
use mixdog_agent::agent_tool::scope::SessionFacts;
use mixdog_agent::agent_tool::scope::TagRecord;
use mixdog_agent::agent_tool::views::WorkerFacts;
use mixdog_agent::agent_tool::views::WorkerLive;
use mixdog_agent::agent_tool::views::Workers;
use mixdog_agent::agent_tool::{AgentParts, AgentRuntime, assemble};
use mixdog_agent::env::Clock;
use mixdog_agent::response::Termination;
use mixdog_protocol::ThreadId;
use mixdog_tools::exec::TaskNotifier;
use mixdog_tools::orch::agent::AgentReply;
use mixdog_tools::orch::agent::TaskResult;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use mixdog_ai::service::admin_route::Obj;

const START: i64 = 1_772_359_200_000;

pub(crate) struct FixedClock;
impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        START
    }
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

type Log = Arc<Mutex<Vec<Value>>>;

fn log(l: &Log, entry: Value) {
    lock(l).push(entry);
}

fn s(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn numbers(v: &Value) -> Vec<usize> {
    v.as_array().map(|a| a.iter().filter_map(|n| n.as_u64().map(|n| n as usize)).collect()).unwrap_or_default()
}

pub(crate) fn turn_result(v: &Value) -> TurnResult {
    TurnResult {
        content: v["content"].as_str().unwrap_or_default().to_owned(),
        report_content: v.get("reportContent").and_then(Value::as_str).map(str::to_owned),
        termination: v.get("termination").and_then(Value::as_str).map(|t| match t {
            "truncated" => Termination::Truncated,
            "empty" => Termination::Empty,
            "refusal" => Termination::Refusal,
            "quiet" => Termination::Quiet,
            other => panic!("termination {other}"),
        }),
        iterations: v.get("iterations").and_then(Value::as_u64).unwrap_or(1) as u32,
        tool_calls_total: v.get("toolCallsTotal").and_then(Value::as_u64).unwrap_or(0),
        stop_reason: v.get("stopReason").and_then(Value::as_str).map(str::to_owned),
    }
}

// ---- the world's fakes --------------------------------------------------------------------

pub(crate) struct Shared {
    pub(crate) log: Log,
    pub(crate) notices: Log,
    /// The sessions listed again (`revealSession`).
    revealed: Log,
    /// The sessions hidden and not listed again since.
    hidden: Mutex<std::collections::HashSet<String>>,
    steps: Vec<Value>,
    session: Mutex<Value>,
    /// The config the worlds load; a test may change it between calls.
    pub(crate) config: Mutex<Obj>,
    tags: Mutex<HashMap<String, String>>,
    pub(crate) board: JobBoard,
    /// Sessions whose review the store holds for their owner (a completion with no patch of its own
    /// still joins one it holds).
    parked: Mutex<std::collections::HashSet<String>>,
    created: std::sync::atomic::AtomicUsize,
    asks: std::sync::atomic::AtomicUsize,
    in_flight: std::sync::atomic::AtomicUsize,
    holds: Mutex<HashMap<usize, Arc<tokio::sync::Notify>>>,
    hold_create: Vec<usize>,
    hold_ask: Vec<usize>,
    /// The session's model rows: the earlier user row, then each say step's assistant row.
    messages: Mutex<Vec<Option<String>>>,
    /// The shells Node's reap left for the handoff (host.stoppedShellJobs), read once.
    stopped: Mutex<Option<StoppedShellJobs>>,
    /// Per turn, the skill selection it was handed: `{ "skillSelection": text }`, or `{}` for none.
    pub(crate) selections: Mutex<Vec<Value>>,
    /// Per turn, its kind.
    pub(crate) kinds: Mutex<Vec<TurnKind>>,
    /// The agents below the worker as `(session, parent)`, in the order Node linked them.
    children: Vec<(String, String)>,
    /// The sessions whose close does not land (`tree.failClose`).
    fail_close: Vec<String>,
    /// What the tree's cancel answered, or the text it failed with (`treeCancel`).
    pub(crate) tree_cancel: Mutex<Value>,
    /// The tasks the worker started that still run.
    pub(crate) running: Mutex<Vec<RunningTask>>,
    /// The steps of each turn in order (`turns`), in place of `steps`.
    turns: Vec<Vec<Value>>,
    /// Dynamic managed-workspace cwd lock (initialized from `scenario["lock"]`), mutable while a spawn is queued.
    workspace_lock: Mutex<Option<String>>,
    /// When true (`scenario["holdAdmission"]`), admission pauses until `admit_release` is notified.
    hold_admission: bool,
    admit_entered: tokio::sync::Notify,
    admit_release: tokio::sync::Notify,
    load_config_calls: std::sync::atomic::AtomicUsize,
    read_text_calls: std::sync::atomic::AtomicUsize,
    live_sessions: Mutex<HashMap<String, SessionFacts>>,
    worker_rows: Mutex<Vec<TagRecord>>,
    tombstones: Mutex<Vec<TagRecord>>,
}

impl Shared {
    /// The gate the script opens for the nth slow step (a release that comes first is kept).
    fn hold(&self, n: usize) -> Arc<tokio::sync::Notify> {
        lock(&self.holds).entry(n).or_default().clone()
    }
}

struct Sess(Arc<Shared>);
#[async_trait]
impl TurnSessions for Sess {
    async fn message_count(&self, _: &str) -> usize {
        lock(&self.0.messages).len()
    }
    async fn assistant_texts(&self, _: &str, start: usize) -> Vec<AssistantText> {
        lock(&self.0.messages).iter().skip(start).filter_map(|row| row.clone()).map(|content| AssistantText { content, replay: String::new() }).collect()
    }
    fn take_stopped_shell_jobs(&self, _: &str) -> StoppedShellJobs {
        lock(&self.0.stopped).take().unwrap_or_default()
    }
    fn not_done_report(&self, _: &str) -> String {
        String::new()
    }
    async fn run_turn(&self, request: TurnRequest) -> Result<TurnResult, TurnError> {
        use std::sync::atomic::Ordering::SeqCst;
        log(&self.0.log, json!(["ask", handoff_content(&request.prompt, &request.attachments), request.cwd]));
        lock(&self.0.selections).push(request.skill_selection.as_ref().map_or_else(|| json!({}), |text| json!({ "skillSelection": text })));
        lock(&self.0.kinds).push(request.kind);
        let n = self.0.asks.fetch_add(1, SeqCst) + 1;
        self.0.in_flight.fetch_add(1, SeqCst);
        if self.0.hold_ask.contains(&n) {
            self.0.hold(n).notified().await;
        }
        let result = self.script(&request, n).await;
        self.0.in_flight.fetch_sub(1, SeqCst);
        result
    }
    fn unload_runtime(&self, _: &str, reason: &str) {
        log(&self.0.log, json!(format!("unload:{reason}")));
    }
    fn running_tasks(&self, _: &str) -> Vec<RunningTask> {
        lock(&self.0.running).clone()
    }
}
impl Sess {
    async fn script(&self, request: &TurnRequest, n: usize) -> Result<TurnResult, TurnError> {
        for step in self.0.turns.get(n - 1).unwrap_or(&self.0.steps) {
            if let Some(diff) = step.get("tool").and_then(Value::as_str) {
                (request.hooks.on_tool_result)(&ToolResultMessage { ui_diff: Some(diff.to_owned()) });
            } else if let Some(terminal) = step.get("terminal") {
                if let Some(hook) = &request.hooks.on_terminal_result {
                    hook(&turn_result(terminal));
                }
            } else if let Some(notice) = step.get("notify") {
                // A completion of the worker's own tool, as its tools hand it to the turn.
                (request.hooks.notify)(notice["text"].as_str().unwrap_or_default(), &notice["meta"]);
            } else if let Some(result) = step.get("return") {
                return Ok(turn_result(result));
            } else if let Some(error) = step.get("throw") {
                return Err(TurnError::new(s(error, "message")));
            } else if let Some(message) = step.get("wakeTaken").and_then(Value::as_str) {
                // The session refused a wake: another turn of the worker took its completions.
                return Err(TurnError { message: message.to_owned(), wake_taken: true, ..TurnError::default() });
            } else if let Some(text) = step.get("say").and_then(Value::as_str) {
                lock(&self.0.messages).push(Some(text.to_owned()));
            } else if let Some(reason) = step.get("cancelTask").and_then(Value::as_str) {
                let id = self.0.board.list_jobs(&Scope::default()).first().map(|j| j.task_id.clone()).unwrap();
                self.0.board.cancel(&id, reason, CancelNotice::Default);
            } else if let Some(reason) = step.get("cancelTree").and_then(Value::as_str) {
                // The entry `agent close` and the owner's teardown run: the session and the agents below it close, each after its jobs.
                let session = s(&lock(&self.0.session), "id");
                let outcome = cancel_agent_tree(&Closer(self.0.clone()), &self.0.board, &session, reason, CloseOptions::default()).await;
                *lock(&self.0.tree_cancel) = match outcome {
                    Ok(closed) => json!({ "returned": closed, "threw": null }),
                    Err(message) => json!({ "returned": null, "threw": message }),
                };
            } else if let Some(message) = step.get("stall").and_then(Value::as_str) {
                // A stop by the progress watchdog: its sentence, and the handoff the abort carried, if any.
                return Err(TurnError {
                    message: message.to_owned(),
                    partial_handoff: step.get("partialHandoff").and_then(Value::as_str).map(str::to_owned),
                    ..TurnError::default()
                });
            }
        }
        Ok(turn_result(&json!({ "content": "" })))
    }
}

struct Events(Arc<Shared>);
impl SubagentEvents for Events {
    fn start(&self, _: &str, _: &str, _: &str) {
        log(&self.0.log, json!("emit:start"));
    }
    fn stop(&self, _: &str, _: &str, _: &str, status: &str) {
        log(&self.0.log, json!(format!("emit:stop:{status}")));
    }
}

/// The review store ignores a completion that has no owner (beginAgentTurnReview hands none).
struct Review(Arc<Shared>, Mutex<bool>, String, String);
impl ReviewHandle for Review {
    fn complete(&self, patches: Vec<String>) {
        let mut done = lock(&self.1);
        if !*done {
            *done = true;
            // The store takes a completion with a patch, or one for a session whose review it holds.
            let mut parked = lock(&self.0.parked);
            if !self.2.is_empty() && (!patches.is_empty() || parked.contains(&self.3)) {
                parked.insert(self.3.clone());
                log(&self.0.log, json!(["reviewComplete", patches]));
            }
        }
    }
}
struct Reviews(Arc<Shared>);
impl TurnReviews for Reviews {
    fn begin(&self, owner: &str, session: &str, tag: &str, agent: &str) -> Box<dyn ReviewHandle> {
        log(&self.0.log, json!(["reviewBegin", owner, session, { "tag": tag, "agent": agent }]));
        Box::new(Review(self.0.clone(), Mutex::new(false), owner.to_owned(), session.to_owned()))
    }
}

struct Owner(Arc<Shared>);
impl OwnerNotify for Owner {
    fn notify(&self, owner: &str, text: &str, meta: &Value) -> bool {
        log(&self.0.notices, json!({ "session": owner, "text": text, "meta": meta }));
        true
    }
}

struct NoInbox;
impl WorkerInbox for NoInbox {
    fn enqueue_completion(&self, _: &str, _: &str, _: &Value) -> bool {
        false
    }
}

struct Closer(Arc<Shared>);
#[async_trait]
impl Sessions for Closer {
    async fn rehydrate_agent_sessions(&self) -> bool {
        false
    }
    async fn read_session_handoff(&self, _: &str) -> Option<String> {
        None
    }
    async fn close_session(&self, id: &str, reason: &str, _: CloseOptions) -> bool {
        log(&self.0.log, json!(format!("close:{id}:{reason}")));
        true
    }
    async fn close_turn(&self, id: &str, turn: &str, reason: &str) -> bool {
        log(&self.0.log, json!(format!("close-turn:{id}:{turn}:{reason}")));
        true
    }
    async fn try_close_session(&self, id: &str, reason: &str, options: CloseOptions) -> Result<bool, String> {
        let closed = self.close_session(id, reason, options).await;
        if self.0.fail_close.iter().any(|failing| failing == id) {
            return Err(format!("agent session {id} could not be durably closed"));
        }
        Ok(closed)
    }
    async fn descendant_session_ids(&self, _: &str) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    async fn child_session_ids(&self, parent: &str) -> Vec<String> {
        self.0.children.iter().filter(|(_, p)| p == parent).map(|(id, _)| id.clone()).collect()
    }
    fn clear_statusline_route(&self, _: &str) {}
    async fn hide_sessions(&self, hides: &[mixdog_agent::agent_tool::host::Hide]) -> Vec<mixdog_tools::orch::agent::HideFailed> {
        lock(&self.0.hidden).extend(hides.iter().map(|hide| hide.session_id.clone()));
        Vec::new()
    }
    async fn reveal_session(&self, id: &str) {
        lock(&self.0.hidden).remove(id);
        log(&self.0.revealed, json!(id));
    }
    async fn is_hidden(&self, id: &str) -> bool {
        lock(&self.0.hidden).contains(id)
    }
}

struct Slot;

/// A slot that hands nothing back: the task just runs.
struct Immediate;

pub(crate) struct Open;
#[async_trait]
impl Admission for Open {
    async fn acquire(&self, _: &str, _: Option<&str>, cancel: &mixdog_agent::cancel::Cancel) -> Result<Box<dyn Lease>, String> {
        if cancel.is_aborted() {
            return Err("agent task cancelled before resource admission".into());
        }
        Ok(Box::new(Slot))
    }
}

struct GatedAdmission(Arc<Shared>);
#[async_trait]
impl Admission for GatedAdmission {
    async fn acquire(&self, _: &str, _: Option<&str>, cancel: &mixdog_agent::cancel::Cancel) -> Result<Box<dyn Lease>, String> {
        if cancel.is_aborted() {
            return Err("agent task cancelled before resource admission".into());
        }
        if self.0.hold_admission {
            self.0.admit_entered.notify_one();
            tokio::select! {
                () = self.0.admit_release.notified() => {}
                () = cancel.cancelled() => return Err("agent task cancelled before resource admission".into()),
            }
        }
        Ok(Box::new(Slot))
    }
}

/// Every start a job starter recorded, as (tool call, task) pairs.
static RECORDED_STARTS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

pub(crate) struct NoStarts;
impl TaskStarts for NoStarts {
    fn record(&self, call: &str, task: &str) {
        lock(&RECORDED_STARTS).push((call.to_owned(), task.to_owned()));
    }
}

/// A world whose agent reports what its todo list leaves undone, named by the session it is asked about.
struct Todo(Sess);
#[async_trait]
impl TurnSessions for Todo {
    async fn message_count(&self, session_id: &str) -> usize {
        self.0.message_count(session_id).await
    }
    async fn assistant_texts(&self, session_id: &str, start: usize) -> Vec<AssistantText> {
        self.0.assistant_texts(session_id, start).await
    }
    fn not_done_report(&self, session_id: &str) -> String {
        format!("Not done: {session_id}")
    }
    async fn run_turn(&self, request: TurnRequest) -> Result<TurnResult, TurnError> {
        self.0.run_turn(request).await
    }
    fn unload_runtime(&self, session_id: &str, reason: &str) {
        self.0.unload_runtime(session_id, reason)
    }
}

/// The owner of the worker's turns as Node's fakes log it: a claim, its release, an observation.
struct TurnsOwner(Arc<Shared>);
impl TurnOwner for TurnsOwner {
    fn claim(&self, _: &str, _: Option<Arc<mixdog_agent::agent_tool::flow::reconcile::JobHandle>>) -> Claim {
        log(&self.0.log, json!("claim"));
        let shared = self.0.clone();
        Claim::custom("sub-1".into(), Box::new(move |status| log(&shared.log, json!(format!("release:{}", status.word())))))
    }
    fn observe(&self, session_id: &str) -> bool {
        log(&self.0.log, json!(["observe", session_id]));
        true
    }
}
pub(crate) struct Reg(pub(crate) Arc<Shared>);
#[async_trait]
impl Registry for Reg {
    async fn resolve_tombstone_owners(&self) {}
    async fn refresh_tags_from_sessions(&self, _: bool, _: &Scope) -> Result<(), String> {
        log(&self.0.log, json!("refresh"));
        Ok(())
    }
    async fn resolve_tag(&self, tag: &str, _: &Scope, options: ResolveOptions) -> Result<Option<String>, String> {
        log(&self.0.log, json!(format!("resolveTag:{tag}:{}", options.scan_sessions)));
        match lock(&self.0.tags).get(tag).map(String::as_str) {
            Some("THROW") => Err(format!("tag \"{tag}\" is ambiguous")),
            other => Ok(other.map(str::to_owned)),
        }
    }
    async fn live_session(&self, id: &str) -> Option<SessionFacts> {
        lock(&self.0.live_sessions).get(id).cloned()
    }
    fn tag_session(&self, _: &str) -> Option<String> {
        None
    }
    fn has_tag_agent(&self, _: &str) -> bool {
        false
    }
    async fn tag_for_session(&self, _: &str) -> Option<String> {
        Some("scout".into())
    }
    fn unbind_tag(&self, tag: &str) {
        lock(&self.0.tags).remove(tag);
    }
    async fn bind_tag(&self, _: &str, _: &SessionFacts, _: &str) {}
    fn forget_terminal_session(&self, tag: Option<&str>, session_id: &str) {
        log(&self.0.log, json!(format!("forget:{}:{session_id}", tag.unwrap_or_default())));
        if let Some(t) = tag {
            lock(&self.0.tags).remove(t);
        }
        lock(&self.0.live_sessions).remove(session_id);
        lock(&self.0.worker_rows).retain(|row| row.session_id != session_id);
    }
    fn remove_worker_row(&self, _: &str) {}
    /// This registry's writes are its store: what it released is there when the call returns.
    fn release_closed_at(
        &self,
        scope: &Scope,
        tag: Option<&str>,
        root: &str,
        descendants: &[String],
        at: Option<&std::collections::HashMap<String, Option<mixdog_agent::agent_tool::host::TurnMark>>>,
    ) -> mixdog_agent::agent_tool::host::Released {
        use mixdog_agent::agent_tool::host::{Release, ReleaseOutcome, Released};
        self.release_closed(scope, tag, root, descendants);
        let turn = |id: &str| at.and_then(|at| at.get(id)).cloned().flatten();
        let releases = std::iter::once(root.to_owned())
            .chain(descendants.iter().cloned())
            .map(|id| Release::answered(id.clone(), tag.filter(|_| id == root).map(str::to_owned), turn(&id), ReleaseOutcome::Stored))
            .collect();
        Released { releases, spared: Vec::new() }
    }
    fn mark_released(&self, _: &[String]) {}
    fn read_worker_rows(&self, _: &Scope) -> Result<Vec<TagRecord>, String> {
        Ok(lock(&self.0.worker_rows).clone())
    }
    fn read_all_tag_tombstones(&self) -> Vec<TagRecord> {
        lock(&self.0.tombstones).clone()
    }
    fn tag_tombstone_for_tag(&self, tag: &str, scope: &Scope) -> Option<TagRecord> {
        lock(&self.0.tombstones).iter().find(|row| row.tag == tag && scope.owns(&row.owner)).cloned()
    }
    fn consume_tag_tombstone(&self, tombstone: &TagRecord) {
        lock(&self.0.tombstones).retain(|row| !(row.tag == tombstone.tag && row.session_id == tombstone.session_id));
    }
    async fn last_tag_session(&self, _: &str, _: &Scope) -> Option<TagRecord> {
        None
    }
    async fn resumable_tag_session(&self, _: &str, _: &str, _: &Scope) -> Result<Option<Resumable>, String> {
        Ok(None)
    }
}

struct Env;
#[async_trait]
impl Environment for Env {
    async fn is_directory(&self, _: &str) -> bool {
        true
    }
    async fn read_text(&self, _: &str, _: &str, _: &str) -> Result<String, String> {
        Err("no files".into())
    }
    fn current_dir(&self) -> String {
        "/cwd".into()
    }
    fn now_iso(&self) -> String {
        "2026-03-01T10:00:00.000Z".into()
    }
}

struct RigEnv(Arc<Shared>);
#[async_trait]
impl Environment for RigEnv {
    async fn is_directory(&self, _: &str) -> bool {
        true
    }
    async fn read_text(&self, _: &str, _: &str, _: &str) -> Result<String, String> {
        self.0.read_text_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err("no files".into())
    }
    fn current_dir(&self) -> String {
        "/cwd".into()
    }
    fn now_iso(&self) -> String {
        "2026-03-01T10:00:00.000Z".into()
    }
}

pub(crate) struct NoWorkers;
#[async_trait]
impl Workers for NoWorkers {
    async fn session(&self, _: &str) -> Option<WorkerFacts> {
        None
    }
    fn live(&self, _: &str) -> WorkerLive {
        WorkerLive::default()
    }
    async fn entries(&self, _: bool, _: &Scope) -> Vec<(String, WorkerFacts)> {
        Vec::new()
    }
}

/// What the spawn scenario's host answers (`host`) and does (`scenario`).
struct SpawnHost {
    shared: Arc<Shared>,
    scenario: Value,
    host: Value,
}

impl SpawnAdmission for SpawnHost {
    fn workspace_cwd_lock(&self, owners: &[String]) -> Option<String> {
        // The lock is held by one session: it pins a worker only when that session is an owner asked.
        let holder = s(&self.scenario, "lockOwner");
        owners.iter().any(|o| *o == holder).then(|| lock(&self.shared.workspace_lock).clone()).flatten()
    }
    fn enter_worker_spawn(&self, _: &[String]) -> Result<Box<dyn Send>, String> {
        Ok(Box::new(()))
    }
}

#[async_trait]
impl SpawnWorld for SpawnHost {
    async fn load_config(&self) -> Result<Obj, String> {
        self.shared.load_config_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(lock(&self.shared.config).clone())
    }
    fn loaded_config(&self) -> Option<Obj> {
        Some(lock(&self.shared.config).clone())
    }
    async fn route_candidates(&self, _: &Obj, _: &str) -> Result<Vec<Value>, String> {
        if self.host["agent"]["stallCandidates"] == true {
            std::future::pending::<()>().await;
        }
        Ok(self.host["agent"]["candidates"].as_array().cloned().unwrap_or_default())
    }
    async fn agent_defined(&self, _: &str) -> Result<bool, String> {
        Ok(self.host["agent"]["defined"] == true)
    }
    fn agent_disabled(&self, _: &Obj, _: &str) -> bool {
        self.host["agent"]["disabled"] == true
    }
    async fn agent_kind(&self, _: &str) -> Result<Option<String>, String> {
        Ok(self.host["agent"]["kind"].as_str().map(str::to_owned))
    }
    fn is_contact_agent(&self, _: &str, _: Option<&str>) -> bool {
        self.host["agent"]["contact"] == true
    }
    async fn delegation(&self, _: &str) -> Delegation {
        Delegation {
            chain: self.host["delegation"]["chain"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().to_owned()).collect(),
            acting: s(&self.host["delegation"], "acting"),
        }
    }
    async fn agent_permission(&self, _: &str) -> Result<Option<Value>, String> {
        Ok(Some(self.host["agent"]["permission"].clone()).filter(|p| !p.is_null()))
    }
    fn next_tag(&self, _: &str, _: &SpawnContext) -> String {
        s(&self.scenario, "nextTag")
    }
    fn resolve_runtime_spec(&self, preset: &Value, tag: &str) -> Value {
        json!({ "runtime": preset["provider"], "options": { "lane": "agent", "agentId": tag } })
    }
    fn route_window_meta(&self, _: &str, _: &str) -> Option<Value> {
        Some(self.scenario["window"].clone()).filter(|w| !w.is_null())
    }
    fn canonical_surface(&self) -> bool {
        self.scenario["canonical"] == true
    }
    fn can_create_child(&self) -> bool {
        true
    }
    fn prewarm_git_probes(&self, _: &str) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }
    async fn create_child(&self, spec: &Obj, prompt: &str, tag: &str) -> Result<Created, String> {
        use std::sync::atomic::Ordering::SeqCst;
        let n = self.shared.created.fetch_add(1, SeqCst) + 1;
        log(&self.shared.log, json!(["createChild", { "spec": spec, "prompt": prompt, "tag": tag }]));
        if let Some(message) = self.scenario["createThrows"].as_str() {
            return Err(message.to_owned());
        }
        if self.scenario["cancel"] == "during-prep" {
            let id = self.shared.board.list_jobs(&Scope::default()).first().map(|j| j.task_id.clone()).unwrap();
            self.shared.board.cancel(&id, "cancelled mid prep", CancelNotice::Default);
        }
        // A race holds the nth creation open until the script releases it.
        if self.shared.hold_create.contains(&n) {
            self.shared.hold(n).notified().await;
        }
        let mut session = lock(&self.shared.session).clone();
        if n > 1 {
            session["id"] = json!(format!("sess_w{n}"));
        }
        Ok(Created { session, effective_cwd: self.scenario["effectiveCwd"].as_str().map(str::to_owned) })
    }
    async fn ensure_provider(&self, _: &Obj, provider: &str) -> Result<(), String> {
        log(&self.shared.log, json!(["ensureProvider", provider]));
        match self.scenario["ensureThrows"].as_str() {
            Some(message) => Err(message.to_owned()),
            None => Ok(()),
        }
    }
    async fn prepare_session(&self, spec: &Obj) -> Result<Created, String> {
        log(&self.shared.log, json!(["prepareSession", spec]));
        Ok(Created { session: lock(&self.shared.session).clone(), effective_cwd: self.scenario["effectiveCwd"].as_str().map(str::to_owned) })
    }
    fn write_statusline_route(&self, _: &str, _: &Value) {}
    fn bind_tag(&self, tag: &str, session: &Value, descriptor: &Obj) {
        log(&self.shared.log, json!(["bindTag", tag, session["id"], descriptor]));
        lock(&self.shared.tags).insert(tag.to_owned(), s(session, "id"));
    }
    fn prewarm_transport(&self, _: &str, _: &Value) {}
    fn upsert_worker_row(&self, session: &Value, tag: &str, row: &Obj) {
        log(&self.shared.log, json!(["upsert", tag, session["id"], row]));
    }
}

struct SendHost {
    shared: Arc<Shared>,
    scenario: Value,
}

#[async_trait]
impl SendWorld for SendHost {
    async fn session(&self, id: &str) -> Option<Value> {
        Some(lock(&self.shared.session).clone()).filter(|session| session["id"] == id)
    }
    async fn surface_runs(&self, _: &Value) -> bool {
        self.scenario["surface"] == "canonical"
    }
    fn canonical_surface(&self) -> bool {
        self.scenario["surface"] == "canonical"
    }
    async fn is_busy(&self, _: &str) -> bool {
        self.scenario["busy"] == true || self.shared.in_flight.load(std::sync::atomic::Ordering::SeqCst) > 0
    }
    async fn load_config(&self) -> Result<Option<Obj>, String> {
        Ok(Some(lock(&self.shared.config).clone()))
    }
    async fn route_candidates(&self, config: &Obj, agent: &str) -> Result<Vec<Value>, String> {
        Ok(config.get("agents").and_then(|a| a.get(agent)).cloned().into_iter().collect())
    }
    fn can_set_route(&self) -> bool {
        self.scenario["surface"] == "canonical"
    }
    async fn set_route(&self, _: &Value, route: &Value) -> Result<(), String> {
        log(&self.shared.log, json!(["setRoute", route]));
        // The session takes the route it was set to (its next turn's, which is the next one here).
        if self.scenario["setRouteApplies"] == true
            && let Some(route) = route.as_object()
        {
            lock(&self.shared.session).as_object_mut().unwrap().extend(route.clone());
        }
        if let Some(patch) = self.scenario["afterSetRoute"].as_object() {
            let mut session = lock(&self.shared.session);
            session.as_object_mut().unwrap().extend(patch.clone());
        }
        Ok(())
    }
    fn update_session_route(&self, id: &str, route: &Value, _: &Value, cross_provider: bool) {
        log(&self.shared.log, json!(["updateSessionRoute", id, route, cross_provider]));
    }
    fn hold_session_route(&self, id: &str, route: Option<&Value>) {
        log(&self.shared.log, json!(["holdSessionRoute", id, route]));
    }
    async fn enqueue_turn(&self, _: &Value, _: &str, prompt: &str, attachments: &[Value], context: Option<&Value>) -> Result<Option<Value>, String> {
        log(&self.shared.log, json!(["enqueueTurn", handoff_content(prompt, attachments), context]));
        if let Some(refused) = self.scenario["enqueueRefuses"].as_str() {
            return Err(refused.to_owned());
        }
        Ok(Some(self.scenario["enqueueReturns"].clone()).filter(|v| !v.is_null()))
    }
    fn enqueue_pending(&self, id: &str, prompt: &str, attachments: &[Value]) -> Option<u64> {
        if self.scenario["noPending"] == true {
            return None;
        }
        log(&self.shared.log, json!(["enqueuePending", id, handoff_content(prompt, attachments)]));
        self.scenario["pendingDepth"].as_u64()
    }
    async fn rebind_delegation(&self, id: &str, caller: Option<&str>) -> Result<(), String> {
        log(&self.shared.log, json!(["rebindDelegation", id, caller]));
        Ok(())
    }
}

pub(crate) struct Rig {
    pub(crate) shared: Arc<Shared>,
    pub(crate) spawn: Arc<SpawnFlowImpl>,
    pub(crate) send: Arc<SendFlowImpl>,
    /// The assembled agent tool: its `handle` is the tool's own entry.
    pub(crate) runtime: Arc<AgentRuntime>,
}

/// The catalog a scenario's `catalog` rows describe (the model picker's rows, as recorded).
struct RecordedCatalog(Vec<Value>);
#[async_trait]
impl ModelCatalog for RecordedCatalog {
    async fn list(&self, _: ModelListOptions) -> Result<Vec<ModelRow>, String> {
        Ok(self
            .0
            .iter()
            .map(|r| ModelRow {
                provider: s(r, "provider"),
                id: s(r, "id"),
                display: s(r, "display"),
                catalog_complete: r["catalogComplete"] == true,
                row: r.clone(),
            })
            .collect())
    }
}

fn stopped_shells(host: Option<&Value>) -> Option<StoppedShellJobs> {
    let names = |key: &str| -> Vec<String> {
        host.and_then(|h| h.pointer(&format!("/stoppedShellJobs/{key}")))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default()
    };
    host.and_then(|h| h.get("stoppedShellJobs")).map(|_| StoppedShellJobs { stopped: names("stopped"), stopping: names("stopping") })
}

pub(crate) fn rig(scenario: &Value, host: Option<&Value>) -> Rig {
    let clock: Arc<dyn Clock> = Arc::new(FixedClock);
    // The board delivers through the shared state, which holds the board: build the state first
    // with a placeholder board, then the board over the state.
    let placeholder = JobBoard::new(clock.clone(), None, None);
    let config = scenario["config"].as_object().cloned().unwrap_or_default();
    let tags: HashMap<String, String> =
        scenario["tags"].as_object().map(|t| t.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned())).collect()).unwrap_or_default();
    let session = if scenario.get("session").is_some() {
        scenario["session"].clone()
    } else {
        json!({ "id": "sess_w1", "cwd": "/work", "parentSessionId": "lead", "ownerSessionId": "lead" })
    };
    let mut shared = Shared {
        log: Arc::default(),
        notices: Arc::default(),
        revealed: Arc::default(),
        hidden: Mutex::default(),
        steps: scenario["steps"].as_array().cloned().unwrap_or_default(),
        session: Mutex::new(session),
        config: Mutex::new(config),
        tags: Mutex::new(tags),
        board: placeholder,
        parked: Mutex::default(),
        created: Default::default(),
        asks: Default::default(),
        in_flight: Default::default(),
        holds: Mutex::default(),
        hold_create: numbers(&scenario["holdCreate"]),
        hold_ask: numbers(&scenario["holdAsk"]),
        messages: Mutex::new(vec![None]),
        stopped: Mutex::new(stopped_shells(host)),
        selections: Mutex::default(),
        kinds: Mutex::default(),
        children: scenario["tree"]["children"].as_array().map(|rows| rows.iter().map(|c| (s(c, "id"), s(c, "parent"))).collect()).unwrap_or_default(),
        fail_close: scenario["tree"]["failClose"].as_array().map(|ids| ids.iter().map(|id| id.as_str().unwrap().to_owned()).collect()).unwrap_or_default(),
        tree_cancel: Mutex::new(Value::Null),
        running: Mutex::default(),
        turns: scenario["turns"].as_array().map(|turns| turns.iter().map(|steps| steps.as_array().cloned().unwrap_or_default()).collect()).unwrap_or_default(),
        workspace_lock: Mutex::new(scenario["lock"].as_str().map(str::to_owned)),
        hold_admission: scenario["holdAdmission"] == true,
        admit_entered: tokio::sync::Notify::new(),
        admit_release: tokio::sync::Notify::new(),
        load_config_calls: Default::default(),
        read_text_calls: Default::default(),
        live_sessions: Mutex::default(),
        worker_rows: Mutex::default(),
        tombstones: Mutex::default(),
    };
    // The notifier needs the state (its notices); give it its own handle to the same lists.
    let notices = shared.notices.clone();
    let delivered = Arc::new(DeliveredTo(notices));
    shared.board = JobBoard::new(clock.clone(), Some(delivered), None);
    let shared = Arc::new(shared);
    let board = shared.board.clone();
    board.set_error_text(Arc::new(PresentedErrorText));

    let sessions: Arc<dyn TurnSessions> = Arc::new(Sess(shared.clone()));
    let turns: Arc<dyn TurnOwner> = Arc::new(TurnsOwner(shared.clone()));
    // A job cancelled "before" is cancelled by the time its first status goes out, which is before
    // its work is released.
    let status: Arc<dyn Fn() + Send + Sync> = {
        let (l, board, early) = (shared.log.clone(), board.clone(), Mutex::new(scenario["cancel"] == "before"));
        Arc::new(move || {
            log(&l, json!("status"));
            if std::mem::take(&mut *lock(&early)) {
                let id = board.list_jobs(&Scope::default()).first().map(|j| j.task_id.clone()).unwrap();
                board.cancel(&id, "cancelled early", CancelNotice::Default);
            }
        })
    };
    let registry: Arc<dyn Registry> = Arc::new(Reg(shared.clone()));
    let spawn_host = Arc::new(SpawnHost { shared: shared.clone(), scenario: scenario.clone(), host: host.cloned().unwrap_or(Value::Null) });
    // The same assembly the compose root calls.
    let assembled = assemble(AgentParts {
        board: board.clone(),
        clock,
        registry,
        sessions: Arc::new(Closer(shared.clone())),
        turn_sessions: sessions,
        turns,
        reviews: Arc::new(Reviews(shared.clone())),
        events: Arc::new(Events(shared.clone())),
        inbox: Arc::new(NoInbox),
        owner_notify: Arc::new(Owner(shared.clone())),
        admission: Arc::new(GatedAdmission(shared.clone())),
        starts: Arc::new(NoStarts),
        workers: Arc::new(NoWorkers),
        status_changed: status,
        spawn_world: spawn_host.clone(),
        spawn_admission: spawn_host,
        send_world: Arc::new(SendHost { shared: shared.clone(), scenario: scenario.clone() }),
        terminal_trace: Arc::new(NoTrace),
        env: Arc::new(RigEnv(shared.clone())),
        catalog: scenario["catalog"].as_array().map(|rows| Arc::new(RecordedCatalog(rows.clone())) as Arc<dyn ModelCatalog>),
        scopes: Arc::new(NoScopes),
        errors: Arc::new(PlainErrorText),
        default_cwd: "/default".into(),
        mcp_scope_id: None,
        isolation: None,
    });
    let (spawn, send, runtime) = (assembled.spawn, assembled.send, assembled.runtime);
    Rig { shared, spawn, send, runtime }
}

/// No terminal trace, no caller scope: the flows under test never reach them.
struct NoTrace;
#[async_trait]
impl TerminalTrace for NoTrace {
    async fn has_terminal_trace(&self, _: &str, _: &Scope) -> Result<bool, String> {
        Ok(false)
    }
    async fn reap_terminal_trace_for_tag(&self, _: &str, _: &Scope) {}
}

struct NoScopes;
impl CallerScopes for NoScopes {
    fn scope_of(&self, _: &ThreadId) -> Scope {
        Scope::default()
    }
}

struct DeliveredTo(Log);
#[async_trait]
impl TaskNotifier for DeliveredTo {
    async fn finished(&self, owner: &ThreadId, _surface: &str, _task_id: &str, _status: &str, notification: String) -> bool {
        log(&self.0, json!({ "session": owner.as_str(), "text": notification }));
        true
    }
}

// ---- comparing ----------------------------------------------------------------------------

/// A job's meta as its card shows it, with the host process the job was started for.
fn public_meta(meta: &JobMeta, pid: Option<u64>) -> Value {
    let mut out = Map::new();
    let mut put = |key: &str, value: Option<&String>| {
        if let Some(v) = value.filter(|v| !v.is_empty()) {
            out.insert(key.into(), json!(v));
        }
    };
    put("tag", meta.tag.as_ref());
    put("sessionId", meta.session_id.as_ref());
    put("agent", meta.agent.as_ref());
    put("preset", meta.preset.as_ref());
    put("provider", meta.provider.as_ref());
    put("model", meta.model.as_ref());
    put("effort", meta.effort.as_ref());
    if let Some(fast) = meta.fast {
        out.insert("fast".into(), json!(fast));
    }
    if meta.respawned {
        out.insert("respawned".into(), json!(true));
    }
    if meta.resumed {
        out.insert("resumed".into(), json!(true));
    }
    if let Some(enabled) = meta.effort_auto {
        out.insert("effortAuto".into(), json!(enabled.as_bool()));
    }
    if let Some(pid) = pid {
        out.insert("clientHostPid".into(), json!(pid));
    }
    Value::Object(out)
}

fn final_state(rig: &Rig, id: &str, with_label: bool) -> Value {
    let task = rig.shared.board.get(id, &Scope::default()).unwrap();
    let mut out = json!({
        "status": task.status,
        "error": task.error,
        "terminalReason": task.terminal_reason,
        "meta": public_meta(&task.meta, Some(4242)),
        "notified": task.notified,
        "result": match &task.result { Some(TaskResult::Json(v)) => v.clone(), _ => Value::Null },
    });
    if with_label {
        out["label"] = json!(task.label);
    }
    out
}

/// The file and image parts the agent tool resolved from a call's `attachments`.
pub(crate) fn resolved_parts() -> Vec<Value> {
    vec![
        json!({ "type": "file", "attachmentRef": "a".repeat(64), "sizeBytes": 12, "mimeType": "application/pdf", "filename": "spec.pdf" }),
        json!({ "type": "image", "attachmentRef": "b".repeat(64), "sizeBytes": 34, "mimeType": "image/png", "filename": "shot.png" }),
    ]
}

/// The worker's turn text and parts, from the recorded `ask`.
pub(crate) fn asked(rig: &Rig) -> Value {
    lock(&rig.shared.log).iter().find(|entry| entry[0] == "ask").map(|entry| entry[1].clone()).expect("the worker's turn ran")
}

#[test]
fn a_contact_agent_may_not_hand_work_to_itself() {
    use mixdog_agent::agent_tool::flow::spawn::assert_bot_chain_target;
    // Node's text, from `assertBotChainTarget` (`runtime/shared/bot-hops.mjs`).
    let message = assert_bot_chain_target("robot", &[], "robot", "agent spawn").unwrap_err();
    assert_eq!(message, "agent spawn: the contact agent \"robot\" cannot hand work to itself; do it yourself or delegate to a sub-agent");
    assert_eq!(assert_bot_chain_target("", &["x".into()], "x", "agent spawn"), Ok(()));
}

/// Closes recorded with their options, the turn closes with their turn, and a signal when one arrives. A turn close
/// waits for `hold`, when one is set, before it ends.
#[derive(Default)]
pub(crate) struct RecordedCloses {
    pub(crate) calls: Mutex<Vec<(String, String, bool, bool)>>,
    pub(crate) turns: Mutex<Vec<(String, String, String)>>,
    hold: Mutex<Option<Arc<tokio::sync::Notify>>>,
    ended: std::sync::atomic::AtomicUsize,
    arrived: tokio::sync::Notify,
    hidden: Mutex<std::collections::HashSet<String>>,
}
#[async_trait]
impl Sessions for RecordedCloses {
    async fn rehydrate_agent_sessions(&self) -> bool {
        false
    }
    async fn read_session_handoff(&self, _: &str) -> Option<String> {
        None
    }
    async fn close_session(&self, id: &str, reason: &str, options: CloseOptions) -> bool {
        lock(&self.calls).push((id.to_owned(), reason.to_owned(), options.tombstone, options.owner_close));
        self.arrived.notify_one();
        true
    }
    async fn close_turn(&self, id: &str, turn: &str, reason: &str) -> bool {
        lock(&self.turns).push((id.to_owned(), turn.to_owned(), reason.to_owned()));
        self.arrived.notify_one();
        let hold = lock(&self.hold).clone();
        if let Some(hold) = hold {
            hold.notified().await;
        }
        self.ended.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        true
    }
    async fn descendant_session_ids(&self, _: &str) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    fn clear_statusline_route(&self, _: &str) {}
    async fn hide_sessions(&self, hides: &[mixdog_agent::agent_tool::host::Hide]) -> Vec<mixdog_tools::orch::agent::HideFailed> {
        lock(&self.hidden).extend(hides.iter().map(|hide| hide.session_id.clone()));
        Vec::new()
    }
    async fn reveal_session(&self, id: &str) {
        lock(&self.hidden).remove(id);
    }
    async fn is_hidden(&self, id: &str) -> bool {
        lock(&self.hidden).contains(id)
    }
}

/// What a board's notifier is told, with the hop each completion is delivered at.
#[derive(Default)]
struct HopsSeen(Mutex<Vec<(String, u32)>>);
#[async_trait]
impl TaskNotifier for HopsSeen {
    async fn finished(&self, _: &ThreadId, _: &str, task_id: &str, _: &str, _: String) -> bool {
        lock(&self.0).push((task_id.to_owned(), 0));
        true
    }
    async fn finished_at_hop(&self, _: &ThreadId, _: &str, task_id: &str, _: &str, _: String, hop: u32) -> bool {
        lock(&self.0).push((task_id.to_owned(), hop));
        true
    }
}

/// Installs the test backend. Its ticker is per runtime (hang-lanes-138), so each test's deadlines
/// run on its own runtime's clock, paused or not, and nothing outlives the test.
pub(crate) fn backend() {
    mixdog_rt::testing::tokens();
}
pub(crate) async fn settle() {
    for _ in 0..8 {
        mixdog_rt::time::sleep(std::time::Duration::from_millis(15)).await;
    }
}
#[async_trait]
impl Lease for Slot {
    async fn release(self: Box<Self>) {}
    fn yielder(&self) -> std::sync::Arc<dyn mixdog_agent::env::Yielder> {
        std::sync::Arc::new(Immediate)
    }
}
#[async_trait]
impl mixdog_agent::env::Yielder for Immediate {
    async fn run_yielded(&self, task: futures::future::BoxFuture<'_, bool>, _: Option<&mixdog_agent::cancel::Cancel>) -> Result<(), String> {
        task.await;
        Ok(())
    }
}
/// The agent port's own entry with the resolved parts, as `AgentTool::call` hands them over.
pub(crate) async fn execute_with_parts(rig: &Rig, args: Value) {
    use mixdog_core_api::domain::common::AbsPath;
    use mixdog_protocol::ToolCallId;
    use mixdog_tools::orch::agent::{AgentPort, AgentRequest};
    use tokio_util::sync::CancellationToken;
    let (thread, call, cwd, cancel) = (ThreadId::from("lead"), ToolCallId::from("call"), AbsPath::new(std::env::temp_dir()).unwrap(), CancellationToken::new());
    let request =
        AgentRequest { thread: &thread, turn: None, call: &call, parent_task_id: None, args, attachment_parts: resolved_parts(), cwd: &cwd, cancel: &cancel };
    rig.runtime.execute(request).await.expect("the agent port answers");
    settle().await;
    settle().await;
}
type NoResult = Result<Option<mixdog_agent::agent_tool::flow::result::WorkerResult>, String>;

fn job_turn(turn: &str) -> Option<mixdog_agent::agent_tool::flow::reconcile::JobTurn> {
    Some(mixdog_agent::agent_tool::flow::reconcile::JobTurn { session_id: "sess_w1".into(), turn_id: turn.into() })
}

/// `job-start.mjs`: cancelling an agent job closes the turn it submitted with reason `agent-task-cancel` (the host
/// builds the turn's `Session "<id>" closed: closeSession (reason=agent-task-cancel)` text from that reason). The
/// close names that turn: the session itself is not closed, so nothing else that runs on it is reached.
#[tokio::test]
async fn cancelling_an_agent_job_closes_the_turn_it_submitted_with_the_cancel_reason() {
    backend();
    let rig = rig(&json!({}), None);
    let closes = Arc::new(RecordedCloses::default());
    let starter =
        JobStarter::new(rig.shared.board.clone(), closes.clone(), Arc::new(Sess(rig.shared.clone())), Arc::new(Open), Arc::new(NoStarts), Arc::new(|| {}));
    let meta = JobMeta { session_id: Some("sess_w1".into()), ..JobMeta::default() };
    let running = Arc::new(tokio::sync::Notify::new());
    let began = running.clone();
    starter
        .start_job("agent", meta, Default::default(), move |job, _| async move {
            job.set_turn(job_turn("turn-1"));
            began.notify_one();
            std::future::pending::<NoResult>().await
        })
        .expect("started");
    running.notified().await;
    let id = rig.shared.board.list_jobs(&Scope::default()).first().map(|j| j.task_id.clone()).expect("job");
    rig.shared.board.cancel(&id, "user cancelled", CancelNotice::Default);
    closes.arrived.notified().await;
    assert_eq!(*lock(&closes.turns), [("sess_w1".to_owned(), "turn-1".to_owned(), "agent-task-cancel".to_owned())]);
    assert!(lock(&closes.calls).is_empty(), "the session is not closed: {:?}", lock(&closes.calls));
    assert_eq!(
        mixdog_agent::cancel::close_session_reason("sess_w1", "agent-task-cancel"),
        "Session \"sess_w1\" closed: closeSession (reason=agent-task-cancel)"
    );
}

/// A cancelled job has nothing on its session before it submitted a turn and once its turn is over: the cancellation
/// closes nothing then, whatever runs on the session. A turn it submits after the cancellation is closed as it starts.
#[tokio::test(start_paused = true)]
async fn a_cancelled_job_closes_nothing_before_its_turn_started_or_after_it_ended() {
    backend();
    let rig = rig(&json!({}), None);
    let closes = Arc::new(RecordedCloses::default());
    let starter =
        JobStarter::new(rig.shared.board.clone(), closes.clone(), Arc::new(Sess(rig.shared.clone())), Arc::new(Open), Arc::new(NoStarts), Arc::new(|| {}));
    let meta = || JobMeta { session_id: Some("sess_w1".into()), ..JobMeta::default() };

    // Before: the job is still reading the session when it is cancelled, and submits afterwards.
    let submit = Arc::new(tokio::sync::Notify::new());
    let go = submit.clone();
    let early = starter
        .start_job("send", meta(), Default::default(), move |job, _| async move {
            go.notified().await;
            job.set_turn(job_turn("turn-late"));
            std::future::pending::<NoResult>().await
        })
        .expect("started");
    settle().await;
    rig.shared.board.cancel(early.task_id(), "user cancelled", CancelNotice::Default);
    settle().await;
    assert!(lock(&closes.turns).is_empty() && lock(&closes.calls).is_empty(), "nothing of the job runs on the session yet");
    submit.notify_one();
    settle().await;
    assert_eq!(*lock(&closes.turns), [("sess_w1".to_owned(), "turn-late".to_owned(), "agent-task-cancel".to_owned())]);

    // After: its turn ended and the job is collecting its report when it is cancelled.
    let late = starter
        .start_job("send", meta(), Default::default(), move |job, _| async move {
            job.set_turn(job_turn("turn-done"));
            job.set_turn(None);
            std::future::pending::<NoResult>().await
        })
        .expect("started");
    settle().await;
    rig.shared.board.cancel(late.task_id(), "user cancelled", CancelNotice::Default);
    settle().await;
    assert_eq!(lock(&closes.turns).len(), 1, "the ended turn is not closed: {:?}", lock(&closes.turns));
    assert!(lock(&closes.calls).is_empty(), "and the session is never closed: {:?}", lock(&closes.calls));
}

/// A close that began is carried to its end: the job's work ending first does not drop it halfway.
#[tokio::test(start_paused = true)]
async fn a_cancelled_jobs_close_ends_though_its_work_ends_first() {
    backend();
    let rig = rig(&json!({}), None);
    let closes = Arc::new(RecordedCloses::default());
    let hold = Arc::new(tokio::sync::Notify::new());
    *lock(&closes.hold) = Some(hold.clone());
    let starter =
        JobStarter::new(rig.shared.board.clone(), closes.clone(), Arc::new(Sess(rig.shared.clone())), Arc::new(Open), Arc::new(NoStarts), Arc::new(|| {}));
    let finish = Arc::new(tokio::sync::Notify::new());
    let end = finish.clone();
    let job = starter
        .start_job("send", JobMeta { session_id: Some("sess_w1".into()), ..JobMeta::default() }, Default::default(), move |job, _| async move {
            job.set_turn(job_turn("turn-1"));
            end.notified().await;
            Ok::<_, String>(None)
        })
        .expect("started");
    settle().await;
    rig.shared.board.cancel(job.task_id(), "user cancelled", CancelNotice::Default);
    closes.arrived.notified().await;
    finish.notify_one();
    settle().await;
    let ended = || closes.ended.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(ended(), 0, "the close is still under way");
    hold.notify_one();
    settle().await;
    assert_eq!(ended(), 1, "the close that began reached its end");
}

/// Admits the first job and holds every other until it is cancelled.
#[derive(Default)]
struct FirstOnly {
    taken: std::sync::atomic::AtomicBool,
    waiting: tokio::sync::Notify,
    left: tokio::sync::Notify,
}
#[async_trait]
impl Admission for FirstOnly {
    async fn acquire(&self, _: &str, _: Option<&str>, cancel: &mixdog_agent::cancel::Cancel) -> Result<Box<dyn Lease>, String> {
        if !self.taken.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return Ok(Box::new(Slot));
        }
        self.waiting.notify_one();
        cancel.cancelled().await;
        self.left.notify_one();
        Err("agent task cancelled before resource admission".into())
    }
}

/// A job cancelled while it waits for admission started no turn: the session it was to run on, where another job's turn
/// runs, is not closed.
#[tokio::test]
async fn cancelling_a_job_that_has_not_started_closes_no_session() {
    backend();
    let rig = rig(&json!({}), None);
    let closes = Arc::new(RecordedCloses::default());
    let admission = Arc::new(FirstOnly::default());
    let starter =
        JobStarter::new(rig.shared.board.clone(), closes.clone(), Arc::new(Sess(rig.shared.clone())), admission.clone(), Arc::new(NoStarts), Arc::new(|| {}));
    let meta = || JobMeta { session_id: Some("sess_w1".into()), ..JobMeta::default() };
    let running = Arc::new(tokio::sync::Notify::new());
    let began = running.clone();
    starter
        .start_job("send", meta(), Default::default(), move |_, _| async move {
            began.notify_one();
            std::future::pending::<NoResult>().await
        })
        .expect("started");
    running.notified().await;
    let waiting = starter.start_job("send", meta(), Default::default(), |_, _| async { NoResult::Ok(None) }).expect("started");
    admission.waiting.notified().await;
    rig.shared.board.cancel(waiting.task_id(), "user cancelled", CancelNotice::Default);
    admission.left.notified().await;
    assert!(lock(&closes.calls).is_empty(), "the session keeps the turn running on it: {:?}", lock(&closes.calls));
}
/// `agent close` of an agent that has agents below it (`closeSession` is `cancelAgentTree`): the agents below close first,
/// after the jobs bound to them, and the owner's job is cancelled with the close's reason.
#[tokio::test(start_paused = true)]
async fn closing_an_agent_closes_the_agents_below_it_and_cancels_their_jobs() {
    backend();
    let rig = rig(&json!({ "tree": { "children": [{ "id": "sess_c1", "parent": "sess_w1" }] } }), None);
    let starter = JobStarter::new(
        rig.shared.board.clone(),
        Arc::new(Closer(rig.shared.clone())),
        Arc::new(Sess(rig.shared.clone())),
        Arc::new(Open),
        Arc::new(NoStarts),
        Arc::new(|| {}),
    );
    let meta = JobMeta { tag: Some("kid".into()), session_id: Some("sess_c1".into()), ..JobMeta::default() };
    let start = StartContext { caller_session_id: Some("sess_w1".into()), ..StartContext::default() };
    let handle = starter.start_job("spawn", meta, start, |_, _| std::future::pending::<NoResult>()).expect("started");
    settle().await;
    let registry = Reg(rig.shared.clone());
    let closer = Closer(rig.shared.clone());
    let parts = CloseParts { registry: &registry, sessions: &closer, tasks: &rig.shared.board };
    let view = close_resolved(parts, "sess_w1", "sess_w1", &Scope::default(), None, false).await.expect("closes");
    assert!(view.closed);
    settle().await;
    // The cancelled job submitted no turn: it closes nothing of its own, and the tree's closes are the only ones.
    let closes: Vec<Value> = lock(&rig.shared.log).iter().filter(|entry| entry.as_str().is_some_and(|e| e.starts_with("close"))).cloned().collect();
    assert_eq!(closes, [json!("close:sess_c1:cli-agent-close"), json!("close:sess_w1:cli-agent-close")]);
    let job = rig.shared.board.get(handle.task_id(), &Scope::default()).unwrap();
    assert_eq!((job.status.as_str(), job.error.as_deref()), ("cancelled", Some("cli-agent-close")));
}
/// A spawn has no session when it starts and gets one while it runs: its report names what that agent's todo list leaves undone.
#[tokio::test(start_paused = true)]
async fn a_spawns_report_names_what_its_todo_list_leaves_undone() {
    backend();
    let rig = rig(&json!({}), None);
    let starter = JobStarter::new(
        rig.shared.board.clone(),
        Arc::new(Closer(rig.shared.clone())),
        Arc::new(Todo(Sess(rig.shared.clone()))),
        Arc::new(Open),
        Arc::new(NoStarts),
        Arc::new(|| {}),
    );
    let meta = JobMeta { tag: Some("scout".into()), ..JobMeta::default() };
    let start = StartContext { caller_session_id: Some("lead".into()), ..StartContext::default() };
    let board = rig.shared.board.clone();
    starter
        .start_job("spawn", meta, start, move |job, _| async move {
            board.update_meta(job.task_id(), |meta| meta.session_id = Some("sess_late".into()));
            Ok(Some(mixdog_agent::agent_tool::flow::result::WorkerResult { value: json!({ "content": "done" }), error: None }))
        })
        .expect("started");
    settle().await;
    settle().await;
    let notices = lock(&rig.shared.notices).clone();
    assert!(notices.iter().any(|n| n["text"].as_str().is_some_and(|t| t.contains("Not done: sess_late"))), "{notices:?}");
}
/// A job started by a turn at a bot-chain hop is delivered at it: the owner's completion returns at the hop of the turn that
/// started the job (`toolCompletionMeta`, `ctx.hop`); a job started outside a chain is told at none.
#[tokio::test(start_paused = true)]
async fn a_job_started_at_a_hop_completes_at_that_hop() {
    backend();
    let rig = rig(&json!({}), None);
    let seen = Arc::new(HopsSeen::default());
    let board = JobBoard::new(Arc::new(FixedClock), Some(seen.clone()), None);
    let starter =
        JobStarter::new(board, Arc::new(Closer(rig.shared.clone())), Arc::new(Sess(rig.shared.clone())), Arc::new(Open), Arc::new(NoStarts), Arc::new(|| {}));
    let done = |_: Arc<mixdog_agent::agent_tool::flow::reconcile::JobHandle>, _: mixdog_agent::agent_tool::flow::notify::NotifyContext| async {
        Ok::<_, String>(Some(mixdog_agent::agent_tool::flow::result::WorkerResult { value: json!({ "content": "done" }), error: None }))
    };
    let hopped = starter
        .start_job("spawn", JobMeta::default(), StartContext { caller_session_id: Some("lead".into()), hop: Some(json!(3)), ..StartContext::default() }, done)
        .expect("started");
    let plain = starter
        .start_job("spawn", JobMeta::default(), StartContext { caller_session_id: Some("lead".into()), ..StartContext::default() }, done)
        .expect("started");
    settle().await;
    settle().await;
    let told = lock(&seen.0).clone();
    assert!(told.contains(&(hopped.task_id().to_owned(), 3)), "{told:?}");
    assert!(told.contains(&(plain.task_id().to_owned(), 0)), "{told:?}");
}

// ---- the flows with their world written out -----------------------------------------------------------------------------------

fn world_config() -> Value {
    json!({
        "default": "main-preset",
        "presets": [{ "id": "main-preset", "name": "MAIN", "provider": "anthropic", "model": "opus", "effort": "high" }],
        "agents": { "worker": { "provider": "openai", "model": "gpt-5", "effort": "medium" } },
    })
}

/// A worker agent `worker` on its own route; the worker's turn calls a tool, then answers `answer`.
fn spawn_world(answer: &str) -> (Value, Value) {
    let scenario = json!({
        "args": { "agent": "worker", "prompt": "do it", "tag": "scout" }, "callerCwd": "/work",
        "context": { "callerSessionId": "lead", "ownerSessionId": "lead", "clientHostPid": 4242, "cwd": "/work" },
        "respawned": false, "config": world_config(), "tags": {}, "nextTag": "worker-1", "lock": null, "lockOwner": "lead", "owner": "lead",
        "window": null, "ensureThrows": null, "effectiveCwd": null, "createThrows": null, "cancel": null,
        "steps": [{ "tool": "diff-1" }, { "terminal": { "content": answer } }, { "return": { "content": answer } }], "canonical": true,
    });
    let host = json!({
        "agent": { "name": "worker", "defined": true, "disabled": false, "kind": null, "contact": false, "permission": null,
            "candidates": [{ "provider": "openai", "model": "gpt-5", "effort": "medium" }] },
        "delegation": { "chain": ["lead"], "acting": "lead" },
    });
    (scenario, host)
}

/// A live worker `scout` on `sess_w1`, idle, that answers `answer` to a send.
fn send_world(op: &str, answer: &str) -> Value {
    json!({
        "op": op, "args": { "tag": "scout", "prompt": "follow up" },
        "session": { "id": "sess_w1", "agent": "worker", "provider": "openai", "model": "gpt-5", "cwd": "/work", "parentSessionId": "lead",
            "ownerSessionId": "lead", "clientHostPid": 4242, "messages": [{ "role": "user", "content": "earlier" }] },
        "surface": "process", "busy": false, "noPending": false, "pendingDepth": 1, "enqueueReturns": null, "afterSetRoute": null,
        "config": world_config(), "tags": { "scout": "sess_w1" }, "noCaller": false, "extras": {}, "route": null,
        "steps": [{ "tool": "diff-1" }, { "terminal": { "content": answer } }, { "return": { "content": answer } }],
    })
}

fn caller_context() -> SpawnContext {
    SpawnContext {
        caller_session_id: Some("lead".into()),
        session_id: None,
        owner_session_id: Some("lead".into()),
        client_host_pid: Some(4242),
        ..SpawnContext::default()
    }
}

#[tokio::test(start_paused = true)]
async fn a_spawn_runs_the_worker_on_its_agents_route_and_tells_the_caller_when_it_is_done() {
    backend();
    let (scenario, host) = spawn_world("done");
    let rig = rig(&scenario, Some(&host));
    let context = caller_context();
    let job = rig.spawn.start_deferred_spawn_job(&scenario["args"], "/work", &context, &context, SpawnOptions::default()).await.expect("started");
    let task = rig.shared.board.get(job.task_id(), &Scope::default()).unwrap();
    let meta = public_meta(&task.meta, None);
    assert_eq!(
        meta,
        json!({ "tag": "scout", "agent": "worker", "preset": "agent-worker", "provider": "openai", "model": "gpt-5", "effort": "medium", "effortAuto": false })
    );
    settle().await;
    settle().await;
    let state = final_state(&rig, job.task_id(), true);
    assert_eq!((state["status"].as_str(), state["notified"].as_bool()), (Some("completed"), Some(true)));
    assert_eq!(state["result"]["content"], "done");
    let notices = lock(&rig.shared.notices).clone();
    assert!(
        notices.iter().any(|n| n["session"] == "lead" && n["text"].as_str().is_some_and(|t| t.contains("<status>completed</status>") && t.contains("done"))),
        "{notices:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_send_to_an_idle_worker_runs_its_turn_as_a_job_and_tells_the_caller() {
    backend();
    let scenario = send_world("dispatch", "sent");
    let rig = rig(&scenario, None);
    let context = caller_context();
    let session = lock(&rig.shared.session).clone();
    let prepared = Prepared {
        args: scenario["args"].clone(),
        session: SessionFacts { id: "sess_w1".into(), agent: s(&session, "agent"), cwd: s(&session, "cwd"), ..SessionFacts::default() },
        session_id: "sess_w1".into(),
        prompt: Some("follow up".into()),
        route: None,
    };
    let reply = rig.send.dispatch_to_existing_session(&prepared, &context, DispatchOptions::default()).await.expect("dispatched");
    assert!(matches!(reply, AgentReply::Task { .. }), "an idle worker takes the turn at once");
    settle().await;
    settle().await;
    let id = rig.shared.board.list_jobs(&Scope::default()).first().map(|t| t.task_id.clone()).expect("the send's job");
    let state = final_state(&rig, &id, false);
    assert_eq!((state["status"].as_str(), state["result"]["content"].as_str()), (Some("completed"), Some("sent")));
    assert_eq!(asked(&rig), "follow up");
}

#[tokio::test(start_paused = true)]
async fn waking_an_idle_worker_reveals_its_session_and_runs_its_wake_turn_with_an_empty_prompt() {
    backend();
    let mut scenario = send_world("wake", "woken");
    scenario["steps"] = json!([{ "return": { "content": "woken" } }]);
    let rig = rig(&scenario, None);
    rig.send.wake_worker("sess_w1", Box::new(())).await.expect("woken");
    settle().await;
    settle().await;
    assert_eq!(*lock(&rig.shared.revealed), [json!("sess_w1")]);
    assert_eq!(asked(&rig), "");
    assert_eq!(*lock(&rig.shared.kinds), [TurnKind::Wake], "the turn takes the queued completions as its input");
    assert!(rig.send.wake_worker("", Box::new(())).await.is_err(), "no session, no wake");
}

/// A worker whose turn ends while a task it started still runs (a dev server that never ends on its own) is reported
/// then, not held: its owner hears the answer at once with the task named as still running, in the notice and in what it
/// reads of the job. The task's end wakes the worker with its completion; that turn is a job of its own, whose report
/// comes next, and the first report is not repeated.
#[tokio::test(start_paused = true)]
async fn a_worker_ending_its_turn_with_a_running_task_is_reported_then_naming_it_and_its_wake_reports_again() {
    backend();
    let mut scenario = send_world("dispatch", "unused");
    scenario["turns"] = json!([
        [{ "terminal": { "content": "dev server started" } }, { "return": { "content": "dev server started" } }],
        [{ "terminal": { "content": "dev server exited" } }, { "return": { "content": "dev server exited" } }],
    ]);
    let rig = rig(&scenario, None);
    *lock(&rig.shared.running) =
        vec![RunningTask { task_id: "task_dev".into(), surface: "shell".into(), label: "npm run dev".into(), running_ms: Some(1_860_000) }];
    let session = lock(&rig.shared.session).clone();
    let prepared = Prepared {
        args: scenario["args"].clone(),
        session: SessionFacts { id: "sess_w1".into(), agent: s(&session, "agent"), cwd: s(&session, "cwd"), ..SessionFacts::default() },
        session_id: "sess_w1".into(),
        prompt: Some("start the dev server".into()),
        route: None,
    };
    rig.send.dispatch_to_existing_session(&prepared, &caller_context(), DispatchOptions::default()).await.expect("dispatched");
    settle().await;
    settle().await;
    let reports = |answer: &str| -> Vec<String> {
        let notices = lock(&rig.shared.notices);
        notices.iter().filter(|n| n["session"] == "lead").filter_map(|n| n["text"].as_str()).filter(|t| t.contains(answer)).map(str::to_owned).collect()
    };
    let first = rig.shared.board.list_jobs(&Scope::default()).first().map(|t| t.task_id.clone()).expect("the send's job");
    let state = final_state(&rig, &first, false);
    assert_eq!(state["status"], "completed", "the turn's end reports the job though its task runs on");
    let named = "- task_dev (shell, running for 31m): npm run dev\nEnd a shell command nobody needs with task cancel and its id.";
    assert!(state["result"]["content"].as_str().is_some_and(|c| c.starts_with("dev server started") && c.contains(named)), "{state}");
    let started = reports("dev server started");
    assert_eq!(started.len(), 1, "{:?}", lock(&rig.shared.notices));
    assert!(started[0].contains(&first) && started[0].contains("Still running") && started[0].contains(named), "{}", started[0]);

    // The task ends: its completion wakes the worker, whose turn is a job and a report of its own.
    lock(&rig.shared.running).clear();
    rig.send.wake_worker("sess_w1", Box::new(())).await.expect("woken");
    settle().await;
    settle().await;
    assert_eq!(*lock(&rig.shared.kinds), [TurnKind::Send, TurnKind::Wake]);
    let jobs = rig.shared.board.list_jobs(&Scope::default());
    let woken = jobs.iter().find(|job| job.task_id != first).map(|job| job.task_id.clone()).unwrap_or_else(|| panic!("the wake's own job: {jobs:?}"));
    let state = final_state(&rig, &woken, false);
    assert_eq!((state["status"].as_str(), state["result"]["content"].as_str()), (Some("completed"), Some("dev server exited")));
    let exited = reports("dev server exited");
    assert_eq!(exited.len(), 1, "{:?}", lock(&rig.shared.notices));
    assert!(exited[0].contains(&woken) && !exited[0].contains("Still running"), "nothing runs any more: {}", exited[0]);
    assert_eq!(reports("dev server started").len(), 1, "the first report is not repeated");
}

/// A send and a wake of the same worker, both jobs of its owner, run their own turns one after the other: the wake's
/// job waits while the send's turn runs, then asks its own turn.
#[tokio::test(start_paused = true)]
async fn a_send_and_a_wake_of_one_worker_run_their_own_turns_one_after_the_other() {
    backend();
    let mut scenario = send_world("dispatch", "answered");
    scenario["holdAsk"] = json!([1]);
    let rig = rig(&scenario, None);
    let session = lock(&rig.shared.session).clone();
    let prepared = Prepared {
        args: scenario["args"].clone(),
        session: SessionFacts { id: "sess_w1".into(), agent: s(&session, "agent"), cwd: s(&session, "cwd"), ..SessionFacts::default() },
        session_id: "sess_w1".into(),
        prompt: Some("follow up".into()),
        route: None,
    };
    rig.send.dispatch_to_existing_session(&prepared, &caller_context(), DispatchOptions::default()).await.expect("dispatched");
    settle().await;
    rig.send.wake_worker("sess_w1", Box::new(())).await.expect("woken");
    settle().await;
    assert_eq!(*lock(&rig.shared.kinds), [TurnKind::Send], "the wake waits for the send's turn to end");
    let jobs = rig.shared.board.list_jobs(&Scope::default());
    assert_eq!(jobs.len(), 2);
    assert_eq!(jobs[1].turn_stage.map(|(stage, _)| stage), Some(mixdog_agent::agent_tool::flow::stages::TurnStage::Waiting));
    rig.shared.hold(1).notify_one();
    settle().await;
    settle().await;
    assert_eq!(*lock(&rig.shared.kinds), [TurnKind::Send, TurnKind::Wake]);
    let asks: Vec<Value> = lock(&rig.shared.log).iter().filter(|entry| entry[0] == "ask").map(|entry| entry[1].clone()).collect();
    assert_eq!(asks, [json!("follow up"), json!("")], "each turn is asked its own prompt");
    let jobs = rig.shared.board.list_jobs(&Scope::default());
    assert!(jobs.iter().all(|job| job.operation == "send" && job.status == "completed"), "{jobs:?}");
}

#[tokio::test(start_paused = true)]
async fn the_files_and_images_of_a_call_reach_the_first_turn_of_a_spawn_and_the_turn_of_a_send() {
    backend();
    let (scenario, host) = spawn_world("done");
    let spawned = rig(&scenario, Some(&host));
    execute_with_parts(&spawned, json!({ "type": "spawn", "agent": "worker", "prompt": "do it", "tag": "scout" })).await;
    let sent = rig(&send_world("dispatch", "sent"), None);
    execute_with_parts(&sent, json!({ "type": "send", "tag": "scout", "prompt": "follow up" })).await;
    for (rig, prompt) in [(&spawned, "do it"), (&sent, "follow up")] {
        let content = asked(rig);
        let items = content.as_array().unwrap_or_else(|| panic!("a turn with parts asks with a list: {content}"));
        assert_eq!(items.len(), 3, "the prompt, the file and the image: {content}");
        assert_eq!(items[0]["text"], prompt);
        assert_eq!((items[1]["filename"].as_str(), items[2]["filename"].as_str()), (Some("spec.pdf"), Some("shot.png")));
    }
}

#[tokio::test(start_paused = true)]
async fn a_foreground_run_ends_with_the_workers_answer_and_closes_its_session() {
    backend();
    let (scenario, host) = spawn_world("done");
    let rig = rig(&scenario, Some(&host));
    let cancel = tokio_util::sync::CancellationToken::new();
    let (session, content) = rig.spawn.run_to_completion(&scenario["args"], "/work", &caller_context(), &cancel).await.expect("the run completes");
    assert_eq!(content, "done");
    let session = session.expect("the run's session");
    let closed = lock(&rig.shared.log).iter().any(|entry| *entry == json!(format!("close:{session}:routine-executor-finished")));
    assert!(closed, "the agent's session is closed once the run is over");
}

#[tokio::test(start_paused = true)]
async fn same_tag_spawn_reuse_marks_task_reused_with_follow_up_note() {
    backend();
    let scenario = send_world("dispatch", "reused answer");
    let rig = rig(&scenario, None);
    let session = lock(&rig.shared.session).clone();
    let prepared = Prepared {
        args: scenario["args"].clone(),
        session: SessionFacts { id: "sess_w1".into(), agent: s(&session, "agent"), cwd: s(&session, "cwd"), ..SessionFacts::default() },
        session_id: "sess_w1".into(),
        prompt: Some("continue here".into()),
        route: None,
    };
    let reply = rig
        .send
        .dispatch_to_existing_session(&prepared, &caller_context(), DispatchOptions { reused: true, ..DispatchOptions::default() })
        .await
        .expect("reused dispatch");
    let AgentReply::Task { view, .. } = reply else { panic!("expected Task reply, got {reply:?}") };
    assert!(view.reused, "reused flag should be set");
    let note = view.note.as_deref().unwrap_or_default();
    assert!(note.contains("reused open session") && note.contains("close first for a fresh session"), "{note}");
}

#[tokio::test(start_paused = true)]
async fn waking_a_worker_after_a_failed_task_links_prior_failed_task_in_notice() {
    backend();
    let mut scenario = send_world("wake", "recovered output");
    scenario["steps"] = json!([{ "return": { "content": "recovered output" } }]);
    let rig = rig(&scenario, None);
    let prior_id = rig
        .shared
        .board
        .register(mixdog_agent::agent_tool::board::NewJob {
            task_id: Some("task_prior_fail".into()),
            operation: "send".into(),
            owner: mixdog_agent::agent_tool::board::JobOwner { caller_session_id: Some("lead".into()), owner_session_id: Some("lead".into()), host_pid: None },
            meta: mixdog_agent::agent_tool::board::JobMeta {
                tag: Some("scout".into()),
                session_id: Some("sess_w1".into()),
                ..mixdog_agent::agent_tool::board::JobMeta::default()
            },
            ..mixdog_agent::agent_tool::board::NewJob::default()
        })
        .unwrap();
    rig.shared.board.complete(
        &prior_id,
        mixdog_agent::agent_tool::board::Completion {
            error: Some("The agent's session was closed.".into()),
            notify: false,
            ..mixdog_agent::agent_tool::board::Completion::new("failed")
        },
    );
    rig.send.wake_worker("sess_w1", Box::new(())).await.expect("woken");
    settle().await;
    settle().await;
    let notices = lock(&rig.shared.notices).clone();
    assert!(
        notices
            .iter()
            .any(|n| n["text"].as_str().is_some_and(|t| t.contains("auto-resumed after failed task task_prior_fail") && t.contains("recovered output"))),
        "{notices:?}"
    );
}

/// Multi-turn isolated work, same-tag reuse, close-without-integrate, same-tag respawn into the
/// kept copy, and exact-task integration driven through the real assembled `AgentRuntime`,
/// `SpawnFlowImpl`, `SendFlowImpl`, `JobBoard`, and `WorkerTurns`.
#[tokio::test(start_paused = true)]
async fn isolated_worker_multiturn_tag_reuse_and_kept_copy_continuation_through_real_dispatch() {
    use mixdog_agent::agent_tool::isolation::IsolatedWorkerInfo;
    use mixdog_agent::agent_tool::isolation::IsolationFailure;
    use mixdog_agent::agent_tool::isolation::IsolationPort;
    use mixdog_agent::agent_tool::scope::Caller;
    use mixdog_agent::agent_tool::scope::Owner;
    use mixdog_tools::orch::agent::IntegrateView;
    use tokio_util::sync::CancellationToken;

    backend();

    struct DispatchState {
        next_session: std::sync::atomic::AtomicUsize,
        live: Mutex<HashMap<String, Value>>,
        tags: Mutex<HashMap<String, String>>,
        released: Mutex<std::collections::HashSet<String>>,
        turns_asked: Mutex<Vec<(String, String, String)>>,
        created_copies: Mutex<Vec<String>>,
        copies: Mutex<Vec<IsolatedWorkerInfo>>,
        integrated: Mutex<Vec<String>>,
        cleaned_builds: Mutex<Vec<String>>,
        config: Obj,
    }

    struct StatefulReg(Arc<DispatchState>);
    #[async_trait]
    impl Registry for StatefulReg {
        async fn resolve_tombstone_owners(&self) {}
        async fn refresh_tags_from_sessions(&self, _: bool, _: &Scope) -> Result<(), String> {
            Ok(())
        }
        async fn resolve_tag(&self, tag: &str, _: &Scope, _: ResolveOptions) -> Result<Option<String>, String> {
            let sid = lock(&self.0.tags).get(tag).cloned();
            if sid.as_deref().is_some_and(|id| lock(&self.0.released).contains(id)) {
                return Ok(None);
            }
            Ok(sid)
        }
        fn tag_session(&self, tag: &str) -> Option<String> {
            lock(&self.0.tags).get(tag).cloned()
        }
        async fn live_session(&self, id: &str) -> Option<SessionFacts> {
            if lock(&self.0.released).contains(id) {
                return None;
            }
            let s_val = lock(&self.0.live).get(id)?.clone();
            Some(SessionFacts {
                id: id.to_owned(),
                agent: s(&s_val, "agent"),
                cwd: s(&s_val, "cwd"),
                owner: Owner { parent_session_id: "lead".into(), owner_session_id: "lead".into(), client_host_pid: Some(4242) },
                ..SessionFacts::default()
            })
        }
        fn has_tag_agent(&self, tag: &str) -> bool {
            lock(&self.0.tags).contains_key(tag)
        }
        async fn tag_for_session(&self, id: &str) -> Option<String> {
            lock(&self.0.tags).iter().find(|(_, sid)| sid.as_str() == id).map(|(t, _)| t.clone())
        }
        fn unbind_tag(&self, tag: &str) {
            lock(&self.0.tags).remove(tag);
        }
        async fn bind_tag(&self, tag: &str, session: &SessionFacts, _: &str) {
            lock(&self.0.tags).insert(tag.to_owned(), session.id.clone());
        }
        fn forget_terminal_session(&self, _: Option<&str>, _: &str) {}
        fn remove_worker_row(&self, _: &str) {}
        fn release_closed_at(
            &self,
            _: &Scope,
            tag: Option<&str>,
            root: &str,
            descendants: &[String],
            _: Option<&HashMap<String, Option<TurnMark>>>,
        ) -> Released {
            lock(&self.0.released).insert(root.to_owned());
            if let Some(t) = tag
                && lock(&self.0.tags).get(t).map(String::as_str) == Some(root)
            {
                lock(&self.0.tags).remove(t);
            }
            let releases = std::iter::once(root.to_owned())
                .chain(descendants.iter().cloned())
                .map(|id| Release::answered(id.clone(), tag.filter(|_| id == root).map(str::to_owned), None, ReleaseOutcome::Stored))
                .collect();
            Released { releases, spared: Vec::new() }
        }
        fn mark_released(&self, ids: &[String]) {
            lock(&self.0.released).extend(ids.iter().cloned());
        }
        fn read_worker_rows(&self, _: &Scope) -> Result<Vec<TagRecord>, String> {
            Ok(Vec::new())
        }
        fn read_all_tag_tombstones(&self) -> Vec<TagRecord> {
            Vec::new()
        }
        fn tag_tombstone_for_tag(&self, _: &str, _: &Scope) -> Option<TagRecord> {
            None
        }
        fn consume_tag_tombstone(&self, _: &TagRecord) {}
        async fn last_tag_session(&self, _: &str, _: &Scope) -> Option<TagRecord> {
            None
        }
        async fn resumable_tag_session(&self, _: &str, _: &str, _: &Scope) -> Result<Option<Resumable>, String> {
            Ok(None)
        }
    }

    struct StatefulSessions(Arc<DispatchState>);
    #[async_trait]
    impl Sessions for StatefulSessions {
        async fn rehydrate_agent_sessions(&self) -> bool {
            false
        }
        async fn read_session_handoff(&self, _: &str) -> Option<String> {
            None
        }
        async fn close_session(&self, id: &str, _: &str, _: CloseOptions) -> bool {
            lock(&self.0.released).insert(id.to_owned());
            true
        }
        async fn close_turn(&self, _: &str, _: &str, _: &str) -> bool {
            false
        }
        async fn descendant_session_ids(&self, _: &str) -> Result<Vec<String>, String> {
            Ok(Vec::new())
        }
        fn clear_statusline_route(&self, _: &str) {}
        async fn hide_sessions(&self, _: &[Hide]) -> Vec<mixdog_tools::orch::agent::HideFailed> {
            Vec::new()
        }
        async fn reveal_session(&self, _: &str) {}
        async fn is_hidden(&self, _: &str) -> bool {
            false
        }
    }

    struct StatefulTurnSessions(Arc<DispatchState>);
    #[async_trait]
    impl TurnSessions for StatefulTurnSessions {
        async fn message_count(&self, _: &str) -> usize {
            0
        }
        async fn assistant_texts(&self, _: &str, _: usize) -> Vec<AssistantText> {
            Vec::new()
        }
        fn not_done_report(&self, _: &str) -> String {
            String::new()
        }
        async fn run_turn(&self, request: TurnRequest) -> Result<TurnResult, TurnError> {
            let text = request.prompt.clone();
            lock(&self.0.turns_asked).push((request.session_id.clone(), request.cwd.clone(), text.clone()));
            Ok(TurnResult { content: format!("done:{}:{text}", request.session_id), ..TurnResult::default() })
        }
        fn unload_runtime(&self, _: &str, _: &str) {}
    }

    struct StatefulWorld(Arc<DispatchState>);
    impl SpawnAdmission for StatefulWorld {
        fn workspace_cwd_lock(&self, _: &[String]) -> Option<String> {
            None
        }
        fn enter_worker_spawn(&self, _: &[String]) -> Result<Box<dyn Send>, String> {
            Ok(Box::new(()))
        }
    }
    #[async_trait]
    impl SpawnWorld for StatefulWorld {
        async fn load_config(&self) -> Result<Obj, String> {
            Ok(self.0.config.clone())
        }
        fn loaded_config(&self) -> Option<Obj> {
            Some(self.0.config.clone())
        }
        async fn route_candidates(&self, _: &Obj, _: &str) -> Result<Vec<Value>, String> {
            Ok(vec![json!({ "provider": "openai", "model": "gpt-5", "effort": "medium" })])
        }
        async fn agent_defined(&self, _: &str) -> Result<bool, String> {
            Ok(true)
        }
        fn agent_disabled(&self, _: &Obj, _: &str) -> bool {
            false
        }
        async fn agent_kind(&self, _: &str) -> Result<Option<String>, String> {
            Ok(None)
        }
        fn is_contact_agent(&self, _: &str, _: Option<&str>) -> bool {
            false
        }
        async fn delegation(&self, _: &str) -> Delegation {
            Delegation { chain: Vec::new(), acting: String::new() }
        }
        async fn agent_permission(&self, _: &str) -> Result<Option<Value>, String> {
            Ok(None)
        }
        fn next_tag(&self, _: &str, _: &SpawnContext) -> String {
            "worker-1".into()
        }
        fn resolve_runtime_spec(&self, preset: &Value, tag: &str) -> Value {
            json!({ "runtime": preset["provider"], "options": { "lane": "agent", "agentId": tag } })
        }
        fn route_window_meta(&self, _: &str, _: &str) -> Option<Value> {
            None
        }
        fn canonical_surface(&self) -> bool {
            false
        }
        fn can_create_child(&self) -> bool {
            true
        }
        fn prewarm_git_probes(&self, _: &str) -> BoxFuture<'static, ()> {
            Box::pin(async {})
        }
        async fn create_child(&self, spec: &Obj, _: &str, tag: &str) -> Result<Created, String> {
            let n = self.0.next_session.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            let sid = format!("sess_iso_{n}");
            let cwd = spec.get("cwd").and_then(Value::as_str).unwrap_or("/work").to_owned();
            let mut session = json!({
                "id": sid,
                "agent": "worker",
                "cwd": cwd,
                "agentTag": tag,
                "parentSessionId": "lead",
                "ownerSessionId": "lead",
            });
            if let Some(wid) = spec.get("isolatedWorkerId") {
                session["isolatedWorkerId"] = wid.clone();
            }
            lock(&self.0.live).insert(sid, session.clone());
            Ok(Created { session, effective_cwd: Some(cwd) })
        }
        async fn ensure_provider(&self, _: &Obj, _: &str) -> Result<(), String> {
            Ok(())
        }
        async fn prepare_session(&self, spec: &Obj) -> Result<Created, String> {
            self.create_child(spec, "", "feat").await
        }
        fn write_statusline_route(&self, _: &str, _: &Value) {}
        fn bind_tag(&self, tag: &str, session: &Value, _: &Obj) {
            lock(&self.0.tags).insert(tag.to_owned(), s(session, "id"));
        }
        fn prewarm_transport(&self, _: &str, _: &Value) {}
        fn upsert_worker_row(&self, _: &Value, _: &str, _: &Obj) {}
    }

    #[async_trait]
    impl SendWorld for StatefulWorld {
        async fn session(&self, id: &str) -> Option<Value> {
            if lock(&self.0.released).contains(id) {
                return None;
            }
            lock(&self.0.live).get(id).cloned()
        }
        async fn surface_runs(&self, _: &Value) -> bool {
            false
        }
        fn canonical_surface(&self) -> bool {
            false
        }
        async fn is_busy(&self, _: &str) -> bool {
            false
        }
        async fn load_config(&self) -> Result<Option<Obj>, String> {
            Ok(Some(self.0.config.clone()))
        }
        async fn route_candidates(&self, _: &Obj, _: &str) -> Result<Vec<Value>, String> {
            Ok(vec![json!({ "provider": "openai", "model": "gpt-5", "effort": "medium" })])
        }
        fn can_set_route(&self) -> bool {
            false
        }
        async fn set_route(&self, _: &Value, _: &Value) -> Result<(), String> {
            Ok(())
        }
        fn update_session_route(&self, _: &str, _: &Value, _: &Value, _: bool) {}
        fn hold_session_route(&self, _: &str, _: Option<&Value>) {}
        async fn enqueue_turn(&self, _: &Value, _: &str, _: &str, _: &[Value], _: Option<&Value>) -> Result<Option<Value>, String> {
            Ok(None)
        }
        fn enqueue_pending(&self, _: &str, _: &str, _: &[Value]) -> Option<u64> {
            None
        }
        async fn rebind_delegation(&self, _: &str, _: Option<&str>) -> Result<(), String> {
            Ok(())
        }
    }

    struct StatefulIsolation(Arc<DispatchState>);
    #[async_trait]
    impl IsolationPort for StatefulIsolation {
        async fn create_worker(&self, _: &str, _: &str, tag: &str, _: &CancellationToken) -> Result<IsolatedWorkerInfo, IsolationFailure> {
            let mut created = lock(&self.0.created_copies);
            let idx = created.len() + 1;
            let wid = format!("iso_{tag}_{idx}");
            created.push(wid.clone());
            let info = IsolatedWorkerInfo {
                worker_id: wid,
                worktree_root: format!("/iso/{tag}-{idx}"),
                effective_cwd: format!("/iso/{tag}-{idx}"),
                source_cwd: "/work".into(),
                build_dir: format!("/iso/build-{tag}-{idx}"),
                worker_session_id: None,
                cleanup_on_failure: true,
                setup_failures: vec!["dependency setup \"dotnet (fixture)\" (`dotnet restore`) failed (exit code 1): boom".into()],
            };
            lock(&self.0.copies).push(info.clone());
            Ok(info)
        }
        async fn integrate(&self, worker_id: &str, _: &str, _: Option<&str>, _: &CancellationToken) -> Result<IntegrateView, IsolationFailure> {
            lock(&self.0.integrated).push(worker_id.to_owned());
            let mut copies = lock(&self.0.copies);
            let removed = copies.iter().position(|c| c.worker_id == worker_id).map(|i| copies.remove(i));
            let sid = removed.and_then(|c| c.worker_session_id);
            Ok(IntegrateView {
                worker_id: worker_id.to_owned(),
                tag: Some("feat".into()),
                session_id: sid,
                copy_removed: true,
                touched_paths: vec!["src/feature.rs".into()],
                note: None,
            })
        }
        async fn worker_for_cwd(&self, cwd: &str, _: &str, _: &CancellationToken) -> Option<IsolatedWorkerInfo> {
            lock(&self.0.copies).iter().find(|c| c.worktree_root == cwd || c.effective_cwd == cwd).cloned().map(|mut c| {
                c.cleanup_on_failure = false;
                c
            })
        }
        async fn worker_for_session(&self, session_id: &str, _: &CancellationToken) -> Option<IsolatedWorkerInfo> {
            lock(&self.0.copies).iter().find(|c| c.worker_session_id.as_deref() == Some(session_id)).cloned().map(|mut c| {
                c.cleanup_on_failure = false;
                c
            })
        }
        async fn worker_for_tag(&self, _: &str, tag: &str, _: &str, _: &CancellationToken) -> Option<IsolatedWorkerInfo> {
            lock(&self.0.copies).iter().rev().find(|c| c.worker_id.starts_with(&format!("iso_{tag}_"))).cloned().map(|mut c| {
                c.cleanup_on_failure = false;
                c
            })
        }
        async fn bind_worker_session(&self, worker_id: &str, session_id: &str, _: &CancellationToken) -> Result<(), IsolationFailure> {
            if let Some(copy) = lock(&self.0.copies).iter_mut().find(|c| c.worker_id == worker_id) {
                copy.worker_session_id = Some(session_id.to_owned());
            }
            Ok(())
        }
        async fn remove_build_for_session(&self, session_id: &str, _: &CancellationToken) -> Result<(), IsolationFailure> {
            lock(&self.0.cleaned_builds).push(session_id.to_owned());
            Ok(())
        }
    }

    struct NoopOwner;
    impl TurnOwner for NoopOwner {
        fn claim(&self, _: &str, _: Option<Arc<mixdog_agent::agent_tool::flow::reconcile::JobHandle>>) -> Claim {
            Claim::custom("c".into(), Box::new(|_| {}))
        }
        fn observe(&self, _: &str) -> bool {
            true
        }
    }
    struct NoopReview;
    impl ReviewHandle for NoopReview {
        fn complete(&self, _: Vec<String>) {}
    }
    struct NoopReviews;
    impl TurnReviews for NoopReviews {
        fn begin(&self, _: &str, _: &str, _: &str, _: &str) -> Box<dyn ReviewHandle> {
            Box::new(NoopReview)
        }
    }
    struct NoopEvents;
    impl SubagentEvents for NoopEvents {
        fn start(&self, _: &str, _: &str, _: &str) {}
        fn stop(&self, _: &str, _: &str, _: &str, _: &str) {}
    }
    struct NoopNotify;
    impl OwnerNotify for NoopNotify {
        fn notify(&self, _: &str, _: &str, _: &Value) -> bool {
            true
        }
    }

    let state = Arc::new(DispatchState {
        next_session: std::sync::atomic::AtomicUsize::new(0),
        live: Mutex::new(HashMap::new()),
        tags: Mutex::new(HashMap::new()),
        released: Mutex::new(std::collections::HashSet::new()),
        turns_asked: Mutex::new(Vec::new()),
        created_copies: Mutex::new(Vec::new()),
        copies: Mutex::new(Vec::new()),
        integrated: Mutex::new(Vec::new()),
        cleaned_builds: Mutex::new(Vec::new()),
        config: world_config().as_object().unwrap().clone(),
    });
    let clock: Arc<dyn Clock> = Arc::new(FixedClock);
    let board = JobBoard::new(clock.clone(), None, None);
    let world = Arc::new(StatefulWorld(state.clone()));
    let assembled = assemble(AgentParts {
        board: board.clone(),
        clock,
        registry: Arc::new(StatefulReg(state.clone())),
        sessions: Arc::new(StatefulSessions(state.clone())),
        turn_sessions: Arc::new(StatefulTurnSessions(state.clone())),
        turns: Arc::new(NoopOwner),
        reviews: Arc::new(NoopReviews),
        events: Arc::new(NoopEvents),
        inbox: Arc::new(NoInbox),
        owner_notify: Arc::new(NoopNotify),
        admission: Arc::new(Open),
        starts: Arc::new(NoStarts),
        workers: Arc::new(NoWorkers),
        status_changed: Arc::new(|| {}),
        spawn_world: world.clone(),
        spawn_admission: world.clone(),
        send_world: world,
        terminal_trace: Arc::new(NoTrace),
        env: Arc::new(Env),
        catalog: None,
        scopes: Arc::new(NoScopes),
        errors: Arc::new(PlainErrorText),
        default_cwd: "/work".into(),
        mcp_scope_id: None,
        isolation: Some(Arc::new(StatefulIsolation(state.clone()))),
    });

    let lead = Caller { scope: Scope { caller_session_id: Some("lead".into()), host_pid: Some(4242) }, cwd: "/work".into(), ..Caller::default() };

    // Turn 1: isolated spawn creates one copy and runs in it; nothing integrates at turn end.
    let r1 =
        assembled.runtime.handle(&json!({ "type": "spawn", "agent": "worker", "tag": "feat", "prompt": "turn 1 work", "isolation": "worktree" }), &lead).await;
    let AgentReply::Task { view: v1, .. } = r1 else { panic!("expected spawn task, got {r1:?}") };
    let failed = "dependency setup \"dotnet (fixture)\" (`dotnet restore`) failed (exit code 1): boom";
    assert_eq!(v1.note, Some(format!("the isolated copy was made without: {failed} (the agent is told)")), "the spawner reads what is missing");
    let told = |brief: &str| {
        format!(
            "{brief}\n\n<system-reminder>\nNot prepared when this isolated copy was made; repair it only if your work needs it:\n- {failed}\n</system-reminder>"
        )
    };
    settle().await;
    assert_eq!(lock(&state.created_copies).as_slice(), &["iso_feat_1"]);
    assert!(lock(&state.integrated).is_empty(), "nothing integrates at turn end");

    // Turn 2: send to the same tag runs a second turn in the same session and copy.
    let r2 = assembled.runtime.handle(&json!({ "type": "send", "tag": "feat", "message": "turn 2 follow-up" }), &lead).await;
    assert!(matches!(r2, AgentReply::Task { .. }), "expected send task, got {r2:?}");
    settle().await;
    assert_eq!(lock(&state.created_copies).as_slice(), &["iso_feat_1"]);
    assert!(lock(&state.integrated).is_empty());

    // Turn 3: same-tag spawn on the open isolated worker reuses it without creating a second copy.
    let r3 = assembled.runtime.handle(&json!({ "type": "spawn", "agent": "worker", "tag": "feat", "prompt": "turn 3 reuse" }), &lead).await;
    assert!(matches!(r3, AgentReply::Task { .. }), "expected reused task, got {r3:?}");
    settle().await;
    assert_eq!(lock(&state.created_copies).as_slice(), &["iso_feat_1"]);

    // Close without integrating keeps the copy (drops build dir only).
    let rc = assembled.runtime.handle(&json!({ "type": "close", "tag": "feat" }), &lead).await;
    assert!(matches!(rc, AgentReply::Closed(ref c) if c.closed), "expected closed, got {rc:?}");
    assert_eq!(lock(&state.cleaned_builds).as_slice(), &["sess_iso_1"]);
    assert_eq!(lock(&state.copies).len(), 1, "kept copy must survive un-integrated close");

    // Turn 4: same-tag isolated spawn after un-integrated close continues in the kept copy.
    let r4 = assembled
        .runtime
        .handle(&json!({ "type": "spawn", "agent": "worker", "tag": "feat", "prompt": "turn 4 continue", "isolation": "worktree" }), &lead)
        .await;
    let AgentReply::Task { view: v4, .. } = r4 else { panic!("expected respawn task, got {r4:?}") };
    settle().await;
    assert_eq!(lock(&state.created_copies).as_slice(), &["iso_feat_1"], "must continue in kept copy, not create a second copy");

    let asked = lock(&state.turns_asked).clone();
    assert_eq!(
        asked,
        vec![
            ("sess_iso_1".into(), "/iso/feat-1".into(), told("turn 1 work")),
            ("sess_iso_1".into(), "/iso/feat-1".into(), "turn 2 follow-up".into()),
            ("sess_iso_1".into(), "/iso/feat-1".into(), "turn 3 reuse".into()),
            ("sess_iso_2".into(), "/iso/feat-1".into(), told("turn 4 continue")),
        ]
    );

    // Integrating by the stale task_id from Turn 1 (whose session is no longer bound to the copy) refuses.
    let r_stale = assembled.runtime.handle(&json!({ "type": "integrate", "task_id": v1.task_id }), &lead).await;
    assert!(matches!(r_stale, AgentReply::Text(_)), "stale task_id must refuse: {r_stale:?}");
    assert!(lock(&state.integrated).is_empty());

    // Integrating by Turn 4's task_id succeeds, integrates iso_feat_1, and removes the copy.
    let r_ok = assembled.runtime.handle(&json!({ "type": "integrate", "task_id": v4.task_id }), &lead).await;
    assert!(matches!(r_ok, AgentReply::Integrated(ref v) if v.copy_removed && v.worker_id == "iso_feat_1"), "got {r_ok:?}");
    assert_eq!(lock(&state.integrated).as_slice(), &["iso_feat_1"]);
    assert!(lock(&state.copies).is_empty());
}

/// Admission and reservation of an isolated copy happen atomically: a same-tag respawn paused in
/// route resolution (before its job is registered on the board) blocks a concurrent `integrate`,
/// and an in-flight `integrate` blocks a concurrent same-tag respawn into the kept copy.
#[tokio::test(start_paused = true)]
async fn same_tag_respawn_and_integrate_serialize_admission_and_reservation() {
    use mixdog_agent::agent_tool::isolation::IsolatedWorkerInfo;
    use mixdog_agent::agent_tool::isolation::IsolationFailure;
    use mixdog_agent::agent_tool::isolation::IsolationPort;
    use mixdog_agent::agent_tool::scope::Caller;
    use mixdog_agent::agent_tool::scope::Owner;
    use mixdog_tools::orch::agent::IntegrateView;
    use tokio::sync::Notify;
    use tokio_util::sync::CancellationToken;

    backend();

    struct Gate {
        armed: std::sync::atomic::AtomicBool,
        entered: Notify,
        release: Notify,
    }
    impl Gate {
        fn new() -> Self {
            Self { armed: std::sync::atomic::AtomicBool::new(false), entered: Notify::new(), release: Notify::new() }
        }
        fn arm(&self) {
            self.armed.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        async fn pause_if_armed(&self) {
            if self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
                self.entered.notify_one();
                self.release.notified().await;
            }
        }
    }

    struct RaceState {
        next_session: std::sync::atomic::AtomicUsize,
        live: Mutex<HashMap<String, Value>>,
        tags: Mutex<HashMap<String, String>>,
        released: Mutex<std::collections::HashSet<String>>,
        copies: Mutex<Vec<IsolatedWorkerInfo>>,
        integrated: Mutex<Vec<String>>,
        config: Obj,
        route_gate: Gate,
        integrate_gate: Gate,
    }

    struct RaceReg(Arc<RaceState>);
    #[async_trait]
    impl Registry for RaceReg {
        async fn resolve_tombstone_owners(&self) {}
        async fn refresh_tags_from_sessions(&self, _: bool, _: &Scope) -> Result<(), String> {
            Ok(())
        }
        async fn resolve_tag(&self, tag: &str, _: &Scope, _: ResolveOptions) -> Result<Option<String>, String> {
            let sid = lock(&self.0.tags).get(tag).cloned();
            if sid.as_deref().is_some_and(|id| lock(&self.0.released).contains(id)) {
                return Ok(None);
            }
            Ok(sid)
        }
        fn tag_session(&self, tag: &str) -> Option<String> {
            lock(&self.0.tags).get(tag).cloned()
        }
        async fn live_session(&self, id: &str) -> Option<SessionFacts> {
            if lock(&self.0.released).contains(id) {
                return None;
            }
            let s_val = lock(&self.0.live).get(id)?.clone();
            Some(SessionFacts {
                id: id.to_owned(),
                agent: s(&s_val, "agent"),
                cwd: s(&s_val, "cwd"),
                owner: Owner { parent_session_id: "lead".into(), owner_session_id: "lead".into(), client_host_pid: Some(4242) },
                ..SessionFacts::default()
            })
        }
        fn has_tag_agent(&self, tag: &str) -> bool {
            lock(&self.0.tags).contains_key(tag)
        }
        async fn tag_for_session(&self, id: &str) -> Option<String> {
            lock(&self.0.tags).iter().find(|(_, sid)| sid.as_str() == id).map(|(t, _)| t.clone())
        }
        fn unbind_tag(&self, tag: &str) {
            lock(&self.0.tags).remove(tag);
        }
        async fn bind_tag(&self, tag: &str, session: &SessionFacts, _: &str) {
            lock(&self.0.tags).insert(tag.to_owned(), session.id.clone());
        }
        fn forget_terminal_session(&self, _: Option<&str>, _: &str) {}
        fn remove_worker_row(&self, _: &str) {}
        fn release_closed_at(
            &self,
            _: &Scope,
            tag: Option<&str>,
            root: &str,
            descendants: &[String],
            _: Option<&HashMap<String, Option<TurnMark>>>,
        ) -> Released {
            lock(&self.0.released).insert(root.to_owned());
            if let Some(t) = tag
                && lock(&self.0.tags).get(t).map(String::as_str) == Some(root)
            {
                lock(&self.0.tags).remove(t);
            }
            let releases = std::iter::once(root.to_owned())
                .chain(descendants.iter().cloned())
                .map(|id| Release::answered(id.clone(), tag.filter(|_| id == root).map(str::to_owned), None, ReleaseOutcome::Stored))
                .collect();
            Released { releases, spared: Vec::new() }
        }
        fn mark_released(&self, ids: &[String]) {
            lock(&self.0.released).extend(ids.iter().cloned());
        }
        fn read_worker_rows(&self, _: &Scope) -> Result<Vec<TagRecord>, String> {
            Ok(Vec::new())
        }
        fn read_all_tag_tombstones(&self) -> Vec<TagRecord> {
            Vec::new()
        }
        fn tag_tombstone_for_tag(&self, _: &str, _: &Scope) -> Option<TagRecord> {
            None
        }
        fn consume_tag_tombstone(&self, _: &TagRecord) {}
        async fn last_tag_session(&self, _: &str, _: &Scope) -> Option<TagRecord> {
            None
        }
        async fn resumable_tag_session(&self, _: &str, _: &str, _: &Scope) -> Result<Option<Resumable>, String> {
            Ok(None)
        }
    }

    struct RaceSessions(Arc<RaceState>);
    #[async_trait]
    impl Sessions for RaceSessions {
        async fn rehydrate_agent_sessions(&self) -> bool {
            false
        }
        async fn read_session_handoff(&self, _: &str) -> Option<String> {
            None
        }
        async fn close_session(&self, id: &str, _: &str, _: CloseOptions) -> bool {
            lock(&self.0.released).insert(id.to_owned());
            true
        }
        async fn close_turn(&self, _: &str, _: &str, _: &str) -> bool {
            false
        }
        async fn descendant_session_ids(&self, _: &str) -> Result<Vec<String>, String> {
            Ok(Vec::new())
        }
        fn clear_statusline_route(&self, _: &str) {}
        async fn hide_sessions(&self, _: &[Hide]) -> Vec<mixdog_tools::orch::agent::HideFailed> {
            Vec::new()
        }
        async fn reveal_session(&self, _: &str) {}
        async fn is_hidden(&self, _: &str) -> bool {
            false
        }
        async fn session_gone(&self, id: &str) -> bool {
            lock(&self.0.released).contains(id)
        }
    }

    struct RaceTurnSessions;
    #[async_trait]
    impl TurnSessions for RaceTurnSessions {
        async fn message_count(&self, _: &str) -> usize {
            0
        }
        async fn assistant_texts(&self, _: &str, _: usize) -> Vec<AssistantText> {
            Vec::new()
        }
        fn not_done_report(&self, _: &str) -> String {
            String::new()
        }
        async fn run_turn(&self, request: TurnRequest) -> Result<TurnResult, TurnError> {
            Ok(TurnResult { content: format!("done:{}:{}", request.session_id, request.prompt), ..TurnResult::default() })
        }
        fn unload_runtime(&self, _: &str, _: &str) {}
    }

    struct RaceWorld(Arc<RaceState>);
    impl SpawnAdmission for RaceWorld {
        fn workspace_cwd_lock(&self, _: &[String]) -> Option<String> {
            None
        }
        fn enter_worker_spawn(&self, _: &[String]) -> Result<Box<dyn Send>, String> {
            Ok(Box::new(()))
        }
    }
    #[async_trait]
    impl SpawnWorld for RaceWorld {
        async fn load_config(&self) -> Result<Obj, String> {
            Ok(self.0.config.clone())
        }
        fn loaded_config(&self) -> Option<Obj> {
            Some(self.0.config.clone())
        }
        async fn route_candidates(&self, _: &Obj, _: &str) -> Result<Vec<Value>, String> {
            self.0.route_gate.pause_if_armed().await;
            Ok(vec![json!({ "provider": "openai", "model": "gpt-5", "effort": "medium" })])
        }
        async fn agent_defined(&self, _: &str) -> Result<bool, String> {
            Ok(true)
        }
        fn agent_disabled(&self, _: &Obj, _: &str) -> bool {
            false
        }
        async fn agent_kind(&self, _: &str) -> Result<Option<String>, String> {
            Ok(None)
        }
        fn is_contact_agent(&self, _: &str, _: Option<&str>) -> bool {
            false
        }
        async fn delegation(&self, _: &str) -> Delegation {
            Delegation { chain: Vec::new(), acting: String::new() }
        }
        async fn agent_permission(&self, _: &str) -> Result<Option<Value>, String> {
            Ok(None)
        }
        fn next_tag(&self, _: &str, _: &SpawnContext) -> String {
            "worker-1".into()
        }
        fn resolve_runtime_spec(&self, preset: &Value, tag: &str) -> Value {
            json!({ "runtime": preset["provider"], "options": { "lane": "agent", "agentId": tag } })
        }
        fn route_window_meta(&self, _: &str, _: &str) -> Option<Value> {
            None
        }
        fn canonical_surface(&self) -> bool {
            false
        }
        fn can_create_child(&self) -> bool {
            true
        }
        fn prewarm_git_probes(&self, _: &str) -> BoxFuture<'static, ()> {
            Box::pin(async {})
        }
        async fn create_child(&self, spec: &Obj, _: &str, tag: &str) -> Result<Created, String> {
            let n = self.0.next_session.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            let sid = format!("sess_race_{n}");
            let cwd = spec.get("cwd").and_then(Value::as_str).unwrap_or("/work").to_owned();
            let mut session = json!({
                "id": sid,
                "agent": "worker",
                "cwd": cwd,
                "agentTag": tag,
                "parentSessionId": "lead",
                "ownerSessionId": "lead",
            });
            if let Some(wid) = spec.get("isolatedWorkerId") {
                session["isolatedWorkerId"] = wid.clone();
            }
            lock(&self.0.live).insert(sid, session.clone());
            Ok(Created { session, effective_cwd: Some(cwd) })
        }
        async fn ensure_provider(&self, _: &Obj, _: &str) -> Result<(), String> {
            Ok(())
        }
        async fn prepare_session(&self, spec: &Obj) -> Result<Created, String> {
            self.create_child(spec, "", "race").await
        }
        fn write_statusline_route(&self, _: &str, _: &Value) {}
        fn bind_tag(&self, tag: &str, session: &Value, _: &Obj) {
            lock(&self.0.tags).insert(tag.to_owned(), s(session, "id"));
        }
        fn prewarm_transport(&self, _: &str, _: &Value) {}
        fn upsert_worker_row(&self, _: &Value, _: &str, _: &Obj) {}
    }

    #[async_trait]
    impl SendWorld for RaceWorld {
        async fn session(&self, id: &str) -> Option<Value> {
            if lock(&self.0.released).contains(id) {
                return None;
            }
            lock(&self.0.live).get(id).cloned()
        }
        async fn surface_runs(&self, _: &Value) -> bool {
            false
        }
        fn canonical_surface(&self) -> bool {
            false
        }
        async fn is_busy(&self, _: &str) -> bool {
            false
        }
        async fn load_config(&self) -> Result<Option<Obj>, String> {
            Ok(Some(self.0.config.clone()))
        }
        async fn route_candidates(&self, _: &Obj, _: &str) -> Result<Vec<Value>, String> {
            Ok(vec![json!({ "provider": "openai", "model": "gpt-5", "effort": "medium" })])
        }
        fn can_set_route(&self) -> bool {
            false
        }
        async fn set_route(&self, _: &Value, _: &Value) -> Result<(), String> {
            Ok(())
        }
        fn update_session_route(&self, _: &str, _: &Value, _: &Value, _: bool) {}
        fn hold_session_route(&self, _: &str, _: Option<&Value>) {}
        async fn enqueue_turn(&self, _: &Value, _: &str, _: &str, _: &[Value], _: Option<&Value>) -> Result<Option<Value>, String> {
            Ok(None)
        }
        fn enqueue_pending(&self, _: &str, _: &str, _: &[Value]) -> Option<u64> {
            None
        }
        async fn rebind_delegation(&self, _: &str, _: Option<&str>) -> Result<(), String> {
            Ok(())
        }
    }

    struct RaceIsolation(Arc<RaceState>);
    #[async_trait]
    impl IsolationPort for RaceIsolation {
        async fn create_worker(&self, _: &str, _: &str, tag: &str, _: &CancellationToken) -> Result<IsolatedWorkerInfo, IsolationFailure> {
            let mut copies = lock(&self.0.copies);
            let idx = copies.len() + 1;
            let info = IsolatedWorkerInfo {
                worker_id: format!("iso_{tag}_{idx}"),
                worktree_root: format!("/iso/{tag}-{idx}"),
                effective_cwd: format!("/iso/{tag}-{idx}"),
                source_cwd: "/work".into(),
                build_dir: format!("/iso/build-{tag}-{idx}"),
                worker_session_id: None,
                cleanup_on_failure: true,
                setup_failures: Vec::new(),
            };
            copies.push(info.clone());
            Ok(info)
        }
        async fn integrate(&self, worker_id: &str, _: &str, _: Option<&str>, _: &CancellationToken) -> Result<IntegrateView, IsolationFailure> {
            self.0.integrate_gate.pause_if_armed().await;
            lock(&self.0.integrated).push(worker_id.to_owned());
            let mut copies = lock(&self.0.copies);
            let removed = copies.iter().position(|c| c.worker_id == worker_id).map(|i| copies.remove(i));
            let sid = removed.and_then(|c| c.worker_session_id);
            Ok(IntegrateView {
                worker_id: worker_id.to_owned(),
                tag: Some("race".into()),
                session_id: sid,
                copy_removed: true,
                touched_paths: vec!["src/race.rs".into()],
                note: None,
            })
        }
        async fn worker_for_cwd(&self, cwd: &str, _: &str, _: &CancellationToken) -> Option<IsolatedWorkerInfo> {
            lock(&self.0.copies).iter().find(|c| c.worktree_root == cwd || c.effective_cwd == cwd).cloned().map(|mut c| {
                c.cleanup_on_failure = false;
                c
            })
        }
        async fn worker_for_session(&self, session_id: &str, _: &CancellationToken) -> Option<IsolatedWorkerInfo> {
            lock(&self.0.copies).iter().find(|c| c.worker_session_id.as_deref() == Some(session_id)).cloned().map(|mut c| {
                c.cleanup_on_failure = false;
                c
            })
        }
        async fn worker_for_tag(&self, _: &str, tag: &str, _: &str, _: &CancellationToken) -> Option<IsolatedWorkerInfo> {
            lock(&self.0.copies).iter().rev().find(|c| c.worker_id.starts_with(&format!("iso_{tag}_"))).cloned().map(|mut c| {
                c.cleanup_on_failure = false;
                c
            })
        }
        async fn bind_worker_session(&self, worker_id: &str, session_id: &str, _: &CancellationToken) -> Result<(), IsolationFailure> {
            if let Some(copy) = lock(&self.0.copies).iter_mut().find(|c| c.worker_id == worker_id) {
                copy.worker_session_id = Some(session_id.to_owned());
            }
            Ok(())
        }
        async fn remove_build_for_session(&self, _: &str, _: &CancellationToken) -> Result<(), IsolationFailure> {
            Ok(())
        }
    }

    struct NoopOwner;
    impl TurnOwner for NoopOwner {
        fn claim(&self, _: &str, _: Option<Arc<mixdog_agent::agent_tool::flow::reconcile::JobHandle>>) -> Claim {
            Claim::custom("c".into(), Box::new(|_| {}))
        }
        fn observe(&self, _: &str) -> bool {
            true
        }
    }
    struct NoopReview;
    impl ReviewHandle for NoopReview {
        fn complete(&self, _: Vec<String>) {}
    }
    struct NoopReviews;
    impl TurnReviews for NoopReviews {
        fn begin(&self, _: &str, _: &str, _: &str, _: &str) -> Box<dyn ReviewHandle> {
            Box::new(NoopReview)
        }
    }
    struct NoopEvents;
    impl SubagentEvents for NoopEvents {
        fn start(&self, _: &str, _: &str, _: &str) {}
        fn stop(&self, _: &str, _: &str, _: &str, _: &str) {}
    }
    struct NoopNotify;
    impl OwnerNotify for NoopNotify {
        fn notify(&self, _: &str, _: &str, _: &Value) -> bool {
            true
        }
    }

    let state = Arc::new(RaceState {
        next_session: std::sync::atomic::AtomicUsize::new(0),
        live: Mutex::new(HashMap::new()),
        tags: Mutex::new(HashMap::new()),
        released: Mutex::new(std::collections::HashSet::new()),
        copies: Mutex::new(Vec::new()),
        integrated: Mutex::new(Vec::new()),
        config: world_config().as_object().unwrap().clone(),
        route_gate: Gate::new(),
        integrate_gate: Gate::new(),
    });
    let clock: Arc<dyn Clock> = Arc::new(FixedClock);
    let board = JobBoard::new(clock.clone(), None, None);
    let world = Arc::new(RaceWorld(state.clone()));
    let assembled = assemble(AgentParts {
        board,
        clock,
        registry: Arc::new(RaceReg(state.clone())),
        sessions: Arc::new(RaceSessions(state.clone())),
        turn_sessions: Arc::new(RaceTurnSessions),
        turns: Arc::new(NoopOwner),
        reviews: Arc::new(NoopReviews),
        events: Arc::new(NoopEvents),
        inbox: Arc::new(NoInbox),
        owner_notify: Arc::new(NoopNotify),
        admission: Arc::new(Open),
        starts: Arc::new(NoStarts),
        workers: Arc::new(NoWorkers),
        status_changed: Arc::new(|| {}),
        spawn_world: world.clone(),
        spawn_admission: world.clone(),
        send_world: world,
        terminal_trace: Arc::new(NoTrace),
        env: Arc::new(Env),
        catalog: None,
        scopes: Arc::new(NoScopes),
        errors: Arc::new(PlainErrorText),
        default_cwd: "/work".into(),
        mcp_scope_id: None,
        isolation: Some(Arc::new(RaceIsolation(state.clone()))),
    });

    let runtime = assembled.runtime;
    let lead = Caller { scope: Scope { caller_session_id: Some("lead".into()), host_pid: Some(4242) }, cwd: "/work".into(), ..Caller::default() };

    // Initial isolated worker, then close without integrating so the copy is kept.
    let r1 = runtime.handle(&json!({ "type": "spawn", "agent": "worker", "tag": "race", "prompt": "t1", "isolation": "worktree" }), &lead).await;
    assert!(matches!(r1, AgentReply::Task { .. }), "got {r1:?}");
    settle().await;
    let rc = runtime.handle(&json!({ "type": "close", "tag": "race" }), &lead).await;
    assert!(matches!(rc, AgentReply::Closed(ref c) if c.closed));
    assert_eq!(lock(&state.copies).len(), 1);

    // 1) Same-tag respawn pauses inside route resolution (before job registration). An integrate
    //    starting in that window must be refused immediately.
    state.route_gate.arm();
    let respawn_rt = runtime.clone();
    let respawn_lead = lead.clone();
    let respawn_task = tokio::spawn(async move {
        respawn_rt.handle(&json!({ "type": "spawn", "agent": "worker", "tag": "race", "prompt": "t2", "isolation": "worktree" }), &respawn_lead).await
    });
    state.route_gate.entered.notified().await;

    let racing_integrate = runtime.handle(&json!({ "type": "integrate", "tag": "race" }), &lead).await;
    assert!(matches!(racing_integrate, AgentReply::Text(_)), "integrate during respawn route resolution must refuse: {racing_integrate:?}");
    assert!(lock(&state.integrated).is_empty(), "refused integrate must not touch IsolationPort::integrate");
    assert_eq!(lock(&state.copies).len(), 1, "kept copy must stay intact");

    state.route_gate.release.notify_one();
    let r2 = respawn_task.await.unwrap();
    assert!(matches!(r2, AgentReply::Task { .. }), "respawn should finish cleanly: {r2:?}");
    settle().await;
    assert_eq!(lock(&state.copies).len(), 1, "respawn continued in the kept copy");

    // 2) Close again, then hold integrate in flight: a concurrent same-tag respawn must refuse.
    let rc2 = runtime.handle(&json!({ "type": "close", "tag": "race" }), &lead).await;
    assert!(matches!(rc2, AgentReply::Closed(ref c) if c.closed));

    state.integrate_gate.arm();
    let int_rt = runtime.clone();
    let int_lead = lead.clone();
    let int_task = tokio::spawn(async move { int_rt.handle(&json!({ "type": "integrate", "tag": "race" }), &int_lead).await });
    state.integrate_gate.entered.notified().await;

    let racing_respawn = runtime.handle(&json!({ "type": "spawn", "agent": "worker", "tag": "race", "prompt": "t3", "isolation": "worktree" }), &lead).await;
    assert!(matches!(racing_respawn, AgentReply::Text(_)), "same-tag respawn during integrate must refuse: {racing_respawn:?}");

    state.integrate_gate.release.notify_one();
    let r_int = int_task.await.unwrap();
    assert!(matches!(r_int, AgentReply::Integrated(ref v) if v.copy_removed && v.worker_id == "iso_race_1"), "got {r_int:?}");
    assert!(lock(&state.copies).is_empty());
}

/// Finding 4: if `world.session(&prepared.session_id)` returns `None` after `prepare_send`,
/// `SendFlow::session_of`'s fallback must preserve the isolation metadata captured at prepare time
/// so `TurnPlan::isolated` stays true and the worker never binds its owner's turn review.
#[tokio::test(start_paused = true)]
async fn send_flow_session_of_fallback_preserves_isolated_worker_flag() {
    backend();
    let mut scenario = send_world("dispatch", "sent");
    scenario["session"]["isolatedWorktreeRoot"] = json!("/tmp/iso-wt-fallback");
    scenario["session"]["isolatedWorkerId"] = json!("iw-fallback-1");
    let rig = rig(&scenario, None);

    let prepared = rig.send.prepare_send(&scenario["args"], &Scope::default()).await.expect("prepared");
    assert_eq!(prepared.session.isolated_worktree_root.as_deref(), Some("/tmp/iso-wt-fallback"));
    assert_eq!(prepared.session.isolated_worker_id.as_deref(), Some("iw-fallback-1"));

    // Drop the live session row so `session_of` takes the fallback path.
    *lock(&rig.shared.session) = Value::Null;
    let plan = rig.send.turn_plan(&prepared).await;
    assert!(plan.isolated, "fallback session_of must retain isolation keys so worker never binds owner review");
}

fn locked_spawn_rig(lock_owner: &str, lock_cwd: Option<&str>, hold_admission: bool) -> Rig {
    let (mut scenario, host) = spawn_world("done");
    scenario["lockOwner"] = json!(lock_owner);
    scenario["lock"] = lock_cwd.map_or(Value::Null, |p| json!(p));
    scenario["holdAdmission"] = json!(hold_admission);
    rig(&scenario, Some(&host))
}

fn cwd_spawn_args(cwd: Option<&str>) -> Value {
    let mut args = json!({ "agent": "worker", "prompt": "do it", "tag": "scout" });
    if let Some(cwd) = cwd {
        args["cwd"] = json!(cwd);
    }
    args
}

fn created_cwds(rig: &Rig) -> Vec<String> {
    lock(&rig.shared.log)
        .iter()
        .filter(|e| e[0] == "createChild" || e[0] == "prepareSession")
        .filter_map(|e| e[1].get("spec").unwrap_or(&e[1]).get("cwd").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

fn asked_cwds(rig: &Rig) -> Vec<String> {
    lock(&rig.shared.log).iter().filter(|e| e[0] == "ask").filter_map(|e| e[2].as_str().map(str::to_owned)).collect()
}

fn has_spawn_work(rig: &Rig) -> bool {
    lock(&rig.shared.log).iter().any(|e| {
        matches!(e.as_str(), Some("refresh"))
            || e.as_str().is_some_and(|s| s.starts_with("resolveTag:"))
            || matches!(e[0].as_str(), Some("createChild" | "prepareSession" | "bindTag" | "ask"))
    })
}

fn assert_cwd_eq(actual: &str, expected: &str, label: &str) {
    assert_eq!(std::path::Path::new(actual), std::path::Path::new(expected), "{label}: got {actual:?}, expected {expected:?}");
}

fn assert_cwd_conflict(err: &str, lock_needle: &str, label: &str) {
    let lowered = err.to_lowercase();
    assert!(lowered.contains("cwd") && lowered.contains(lock_needle), "{label}: expected cwd conflict naming locked workspace ({lock_needle}), got: {err}");
}

#[tokio::test(start_paused = true)]
async fn managed_workspace_lock_rejects_conflicting_explicit_cwd_before_work_starts() {
    use mixdog_agent::agent_tool::scope::Caller;
    use std::sync::atomic::Ordering::SeqCst;

    backend();
    let ctx = caller_context();
    let lead_caller = Caller { scope: Scope { caller_session_id: Some("lead".into()), host_pid: Some(4242) }, cwd: "/project".into(), ..Caller::default() };

    // Omitted or blank cwd preserves the managed workspace lock even when caller_cwd differs.
    let rig = locked_spawn_rig("lead", Some("/worktree"), false);
    assert_cwd_eq(&rig.spawn.active_lead_cwd("/project", &lead_caller), "/worktree", "active_lead_cwd preserves lock");
    for (label, cwd) in [("omitted", None), ("blank", Some("   "))] {
        let plan = rig.spawn.resolve_spawn_plan(&cwd_spawn_args(cwd), Some("/project"), &ctx).await.expect(label);
        assert_cwd_eq(&plan.worker_cwd, "/worktree", label);
    }
    let prepared = rig.spawn.prepare_spawn(&cwd_spawn_args(None), Some("/project"), &ctx).await.expect("prepare omitted");
    assert_cwd_eq(&prepared.worker_cwd, "/worktree", "prepare omitted");

    let omitted_deferred = locked_spawn_rig("lead", Some("/worktree"), false);
    let job = omitted_deferred
        .spawn
        .start_deferred_spawn_job(&cwd_spawn_args(None), "/project", &ctx, &ctx, SpawnOptions::default())
        .await
        .expect("deferred omitted starts");
    let done = omitted_deferred.shared.board.wait_terminal(job.task_id()).await.expect("omitted terminal");
    assert_eq!(done.status, "completed");
    assert_cwd_eq(&created_cwds(&omitted_deferred)[0], "/worktree", "deferred omitted createChild");
    assert_cwd_eq(&asked_cwds(&omitted_deferred)[0], "/worktree", "deferred omitted ask");

    // Equivalent explicit cwd spellings succeed and keep the locked worktree root.
    for (caller_cwd, cwd) in [
        (Some("/project"), "/worktree"),
        (Some("/worktree"), "/worktree/"),
        (Some("/worktree"), "/worktree/."),
        (Some("/worktree"), "/worktree/sub/.."),
        (Some("/worktree"), "."),
        (Some("/project"), " /worktree "),
    ] {
        let equal = locked_spawn_rig("lead", Some("/worktree"), false);
        let plan = equal.spawn.resolve_spawn_plan(&cwd_spawn_args(Some(cwd)), caller_cwd, &ctx).await.expect(cwd);
        assert_cwd_eq(&plan.worker_cwd, "/worktree", cwd);
    }
    let equal_prep = locked_spawn_rig("lead", Some("/worktree"), false);
    let prepared = equal_prep.spawn.prepare_spawn(&cwd_spawn_args(Some("/worktree/.")), Some("/project"), &ctx).await.expect("prepare equal");
    assert_cwd_eq(&prepared.worker_cwd, "/worktree", "prepare equal");
    let equal_deferred = locked_spawn_rig("lead", Some("/worktree"), false);
    let job = equal_deferred
        .spawn
        .start_deferred_spawn_job(&cwd_spawn_args(Some("/worktree")), "/project", &ctx, &ctx, SpawnOptions::default())
        .await
        .expect("deferred equal starts");
    let done = equal_deferred.shared.board.wait_terminal(job.task_id()).await.expect("equal terminal");
    assert_eq!(done.status, "completed");
    assert_cwd_eq(&asked_cwds(&equal_deferred)[0], "/worktree", "deferred equal ask");

    #[cfg(windows)]
    {
        for equivalent in ["c:/work/tree", "c:/work/tree/sub/..", r"\\?\C:\Work\Tree\", r"\\?\c:\work\tree\sub\.."] {
            let win_eq = locked_spawn_rig("lead", Some(r"C:\Work\Tree"), false);
            let plan = win_eq.spawn.resolve_spawn_plan(&cwd_spawn_args(Some(equivalent)), Some(r"C:\Project"), &ctx).await.expect(equivalent);
            assert_eq!(plan.worker_cwd, r"C:\Work\Tree", "{equivalent}: canonical locked worktree spelling preserved");
        }
        let win_conflict = locked_spawn_rig("lead", Some(r"C:\Work\Tree"), false);
        let err = win_conflict
            .spawn
            .resolve_spawn_plan(&cwd_spawn_args(Some("c:/work/other")), Some(r"C:\Work\Tree"), &ctx)
            .await
            .err()
            .expect("windows conflicting cwd rejected");
        assert_cwd_conflict(&err, "tree", "windows conflict");
    }
    #[cfg(not(windows))]
    {
        let case_conflict = locked_spawn_rig("lead", Some("/Worktree"), false);
        let err = case_conflict
            .spawn
            .resolve_spawn_plan(&cwd_spawn_args(Some("/worktree")), Some("/Worktree"), &ctx)
            .await
            .err()
            .expect("posix case-mismatched cwd rejected");
        assert_cwd_conflict(&err, "worktree", "posix case conflict");
    }

    // Conflicting explicit cwd is rejected immediately before config lookup, file read, tag claim, session creation, or job registration.
    for conflicting in ["/other/repo", "../other", "sub"] {
        let plan_rig = locked_spawn_rig("lead", Some("/worktree"), false);
        let file_args = json!({ "agent": "worker", "file": "brief.md", "tag": "scout", "cwd": conflicting });
        let err = plan_rig.spawn.resolve_spawn_plan(&file_args, Some("/worktree"), &ctx).await.err().expect("resolve_spawn_plan must reject conflicting cwd");
        assert_cwd_conflict(&err, "worktree", conflicting);
        assert_eq!(plan_rig.shared.load_config_calls.load(SeqCst), 0, "{conflicting}: no config lookup");
        assert_eq!(plan_rig.shared.read_text_calls.load(SeqCst), 0, "{conflicting}: no file read");
        assert!(lock(&plan_rig.shared.log).is_empty(), "{conflicting}: no tag claim or spawn work");

        let prep_rig = locked_spawn_rig("lead", Some("/worktree"), false);
        let err = prep_rig
            .spawn
            .prepare_spawn(&cwd_spawn_args(Some(conflicting)), Some("/worktree"), &ctx)
            .await
            .err()
            .expect("prepare_spawn must reject conflicting cwd");
        assert_cwd_conflict(&err, "worktree", conflicting);
        assert_eq!(prep_rig.shared.load_config_calls.load(SeqCst), 0, "{conflicting}: prepare did no config lookup");
        assert!(lock(&prep_rig.shared.log).is_empty(), "{conflicting}: prepare did no work");

        let job_rig = locked_spawn_rig("lead", Some("/worktree"), false);
        let err = job_rig
            .spawn
            .start_deferred_spawn_job(&cwd_spawn_args(Some(conflicting)), "/worktree", &ctx, &ctx, SpawnOptions::default())
            .await
            .err()
            .expect("start_deferred_spawn_job must reject conflicting cwd before queuing");
        assert_cwd_conflict(&err, "worktree", conflicting);
        assert!(job_rig.shared.board.list_jobs(&Scope::default()).is_empty(), "{conflicting}: no job registered");
        assert_eq!(job_rig.shared.load_config_calls.load(SeqCst), 0, "{conflicting}: deferred did no config lookup");
        assert!(lock(&job_rig.shared.log).is_empty(), "{conflicting}: deferred did no work");
    }

    // Control: without a lock on this owner, explicit cwd continues to be honored.
    for (owner, lock_cwd) in [("lead", None), ("other-lead", Some("/worktree"))] {
        let unlocked = locked_spawn_rig(owner, lock_cwd, false);
        let plan = unlocked.spawn.resolve_spawn_plan(&cwd_spawn_args(Some("/other/repo")), Some("/project"), &ctx).await.expect(owner);
        assert_cwd_eq(&plan.worker_cwd, "/other/repo", owner);
    }
}

#[tokio::test(start_paused = true)]
async fn queued_spawn_rejects_conflicting_cwd_after_managed_workspace_lock_activates() {
    backend();
    let ctx = caller_context();

    // A queued spawn with omitted cwd or an explicit path (absolute or relative) whose submission-time target
    // matches the later lock remains valid and runs in the locked worktree.
    for (label, caller_cwd, cwd, lock_cwd) in [
        ("queued omitted", "/project", None, "/worktree"),
        ("queued equal abs", "/project", Some("/worktree/sub/.."), "/worktree"),
        ("queued matching relative subdir", "/work", Some("trees/wt"), "/work/trees/wt"),
        ("queued matching relative parent", "/work/sub", Some(".."), "/work"),
        ("queued matching relative dot", "/worktree", Some("."), "/worktree"),
    ] {
        let rig = locked_spawn_rig("lead", None, true);
        let job = rig.spawn.start_deferred_spawn_job(&cwd_spawn_args(cwd), caller_cwd, &ctx, &ctx, SpawnOptions::default()).await.expect(label);
        rig.shared.admit_entered.notified().await;
        *lock(&rig.shared.workspace_lock) = Some(lock_cwd.to_owned());
        rig.shared.admit_release.notify_one();
        let done = rig.shared.board.wait_terminal(job.task_id()).await.expect("terminal job");
        assert_eq!(done.status, "completed", "{label}: {done:?}");
        assert_eq!(created_cwds(&rig).len(), 1, "{label}");
        assert_cwd_eq(&created_cwds(&rig)[0], lock_cwd, label);
        assert_eq!(asked_cwds(&rig).len(), 1, "{label}");
        assert_cwd_eq(&asked_cwds(&rig)[0], lock_cwd, label);
    }

    // A queued spawn carrying a conflicting explicit cwd (including relative `.` or `sub` resolved at submission)
    // keeps its submission-time target and fails once the lock activates, rather than rebasing onto the worktree.
    for (label, cwd, expected_target_needle) in [
        ("queued conflicting abs", "/other/repo", "other"),
        ("queued conflicting relative dot", ".", "project"),
        ("queued conflicting relative sub", "sub", "project"),
    ] {
        let rig = locked_spawn_rig("lead", None, true);
        let job = rig.spawn.start_deferred_spawn_job(&cwd_spawn_args(Some(cwd)), "/project", &ctx, &ctx, SpawnOptions::default()).await.expect(label);
        rig.shared.admit_entered.notified().await;
        *lock(&rig.shared.workspace_lock) = Some("/worktree".into());
        rig.shared.admit_release.notify_one();
        let done = rig.shared.board.wait_terminal(job.task_id()).await.expect("terminal job");
        assert_eq!(done.status, "failed", "{label}: queued conflict must fail instead of rebasing: {done:?}");
        let err = done.error.as_deref().unwrap_or_default();
        assert_cwd_conflict(err, "worktree", label);
        assert!(err.to_lowercase().contains(expected_target_needle), "{label}: error must report submission target ({expected_target_needle}), got: {err}");
        assert!(!has_spawn_work(&rig), "{label}: queued conflict must do no tag/session/turn work: {:?}", lock(&rig.shared.log));
    }
}

#[tokio::test(start_paused = true)]
async fn respawn_remembered_cwd_yields_to_managed_workspace_lock_and_preserves_tombstone_on_refusal() {
    use mixdog_agent::agent_tool::scope::{Caller, Owner};

    backend();
    let lead_caller = Caller { scope: Scope { caller_session_id: Some("lead".into()), host_pid: Some(4242) }, cwd: "/worktree".into(), ..Caller::default() };
    let lead_owner = Owner { parent_session_id: "lead".into(), owner_session_id: "lead".into(), client_host_pid: Some(4242) };
    let remembered = |session_id: &str, failure_reason: &str| TagRecord {
        tag: "scout".into(),
        session_id: session_id.into(),
        agent: "worker".into(),
        cwd: "/project".into(),
        owner: lead_owner.clone(),
        failure_reason: failure_reason.into(),
        ..TagRecord::default()
    };

    // 1) Tombstone fresh respawn (dispatch.rs:981-993): explicit conflicting cwd refuses without losing the
    //    tombstone; retrying with omitted cwd inherits the tombstone's agent, treats its remembered cwd as
    //    omitted under the lock, runs in `/worktree`, and then consumes the tombstone.
    let tomb_rig = locked_spawn_rig("lead", Some("/worktree"), false);
    lock(&tomb_rig.shared.tombstones).push(remembered("s_tomb", ""));
    let refused = tomb_rig.runtime.handle(&json!({ "action": "spawn", "tag": "scout", "prompt": "go", "cwd": "/other/repo" }), &lead_caller).await;
    let AgentReply::Text(err) = refused else { panic!("expected refusal, got {refused:?}") };
    assert_cwd_conflict(&err, "worktree", "tombstone explicit conflict");
    assert_eq!(lock(&tomb_rig.shared.tombstones).len(), 1, "tombstone must survive cwd refusal");
    assert!(tomb_rig.shared.board.list_jobs(&Scope::default()).is_empty(), "no job started on refusal");
    assert!(created_cwds(&tomb_rig).is_empty() && asked_cwds(&tomb_rig).is_empty());

    let retried = tomb_rig.runtime.handle(&json!({ "action": "spawn", "tag": "scout", "prompt": "go" }), &lead_caller).await;
    let AgentReply::Task { view, .. } = retried else { panic!("expected respawn task, got {retried:?}") };
    assert!(view.respawned, "tombstone retry must respawn: {view:?}");
    let done = tomb_rig.shared.board.wait_terminal(&view.task_id).await.expect("tombstone respawn terminal");
    assert_eq!(done.status, "completed", "{done:?}");
    assert_cwd_eq(&created_cwds(&tomb_rig)[0], "/worktree", "tombstone respawn createChild");
    assert_cwd_eq(&asked_cwds(&tomb_rig)[0], "/worktree", "tombstone respawn ask");
    assert!(lock(&tomb_rig.shared.tombstones).is_empty(), "tombstone consumed after respawn starts");

    // 2) Compact-failed live respawn (dispatch.rs:923-927): explicit conflict refuses before closing the live
    //    session; omitted cwd closes it, treats remembered live.cwd as omitted under the lock, and respawns in `/worktree`.
    let cf_rig = locked_spawn_rig("lead", Some("/worktree"), false);
    lock(&cf_rig.shared.tags).insert("scout".into(), "s_cf".into());
    lock(&cf_rig.shared.live_sessions).insert(
        "s_cf".into(),
        SessionFacts { id: "s_cf".into(), agent: "worker".into(), cwd: "/project".into(), owner: lead_owner.clone(), ..SessionFacts::default() },
    );
    lock(&cf_rig.shared.worker_rows).push(remembered("s_cf", "compact-failed"));
    let refused = cf_rig.runtime.handle(&json!({ "action": "spawn", "tag": "scout", "prompt": "retry", "cwd": "/other/repo" }), &lead_caller).await;
    let AgentReply::Text(err) = refused else { panic!("expected compact-failed refusal, got {refused:?}") };
    assert_cwd_conflict(&err, "worktree", "compact-failed explicit conflict");
    assert!(lock(&cf_rig.shared.live_sessions).contains_key("s_cf"), "live session must stay open on cwd refusal");
    assert!(!lock(&cf_rig.shared.log).iter().any(|e| e.as_str().is_some_and(|s| s.starts_with("close:s_cf:"))));

    let respawned = cf_rig.runtime.handle(&json!({ "action": "spawn", "tag": "scout", "prompt": "retry" }), &lead_caller).await;
    let AgentReply::Task { view, .. } = respawned else { panic!("expected compact-failed respawn, got {respawned:?}") };
    assert!(view.respawned, "{view:?}");
    let done = cf_rig.shared.board.wait_terminal(&view.task_id).await.expect("compact-failed terminal");
    assert_eq!(done.status, "completed", "{done:?}");
    assert_cwd_eq(&created_cwds(&cf_rig)[0], "/worktree", "compact-failed respawn createChild");
    assert_cwd_eq(&asked_cwds(&cf_rig)[0], "/worktree", "compact-failed respawn ask");

    // 3) Dead-tag send respawn (dispatch.rs:838-844): explicit conflict refuses without consuming tombstone;
    //    omitted cwd treats remembered cwd as omitted under the lock and respawns in `/worktree`.
    let send_rig = locked_spawn_rig("lead", Some("/worktree"), false);
    lock(&send_rig.shared.tombstones).push(remembered("s_dead", ""));
    let refused = send_rig.runtime.handle(&json!({ "action": "send", "tag": "scout", "message": "follow up", "cwd": "/other/repo" }), &lead_caller).await;
    let AgentReply::Text(err) = refused else { panic!("expected dead-tag send refusal, got {refused:?}") };
    assert_cwd_conflict(&err, "worktree", "dead-tag send explicit conflict");
    assert_eq!(lock(&send_rig.shared.tombstones).len(), 1, "tombstone must survive dead-tag send refusal");
    assert!(send_rig.shared.board.list_jobs(&Scope::default()).is_empty());

    let respawned = send_rig.runtime.handle(&json!({ "action": "send", "tag": "scout", "message": "follow up" }), &lead_caller).await;
    let AgentReply::Task { view, .. } = respawned else { panic!("expected dead-tag send respawn, got {respawned:?}") };
    assert!(view.respawned, "{view:?}");
    let done = send_rig.shared.board.wait_terminal(&view.task_id).await.expect("dead-tag send terminal");
    assert_eq!(done.status, "completed", "{done:?}");
    assert_cwd_eq(&created_cwds(&send_rig)[0], "/worktree", "dead-tag send respawn createChild");
    assert_cwd_eq(&asked_cwds(&send_rig)[0], "/worktree", "dead-tag send respawn ask");
    assert!(lock(&send_rig.shared.tombstones).is_empty(), "tombstone consumed after dead-tag send respawn");

    // 3b) Compact-failed dead-tag send (dispatch.rs:798-825): explicit conflict rejects before closing the session.
    let cf_send_rig = locked_spawn_rig("lead", Some("/worktree"), false);
    lock(&cf_send_rig.shared.worker_rows).push(remembered("s_dead_cf", "compact-failed"));
    let refused = cf_send_rig.runtime.handle(&json!({ "action": "send", "tag": "scout", "message": "follow up", "cwd": "/other/repo" }), &lead_caller).await;
    let AgentReply::Text(err) = refused else { panic!("expected compact-failed dead-tag send refusal, got {refused:?}") };
    assert_cwd_conflict(&err, "worktree", "compact-failed dead-tag send explicit conflict");
    assert!(!lock(&cf_send_rig.shared.log).iter().any(|e| e.as_str().is_some_and(|s| s.starts_with("close:s_dead_cf:"))));
    assert_eq!(lock(&cf_send_rig.shared.worker_rows).len(), 1, "worker row must stay intact on refusal");

    // 4) Queued respawn with remembered cwd also yields to a lock that activates before admission releases.
    let queued_rig = locked_spawn_rig("lead", None, true);
    let ctx = caller_context();
    let job = queued_rig
        .spawn
        .start_deferred_spawn_job(
            &cwd_spawn_args(Some("/project")),
            "/project",
            &ctx,
            &ctx,
            SpawnOptions { respawned: true, inherited_cwd: true, ..SpawnOptions::default() },
        )
        .await
        .expect("queued inherited respawn starts");
    queued_rig.shared.admit_entered.notified().await;
    *lock(&queued_rig.shared.workspace_lock) = Some("/worktree".into());
    queued_rig.shared.admit_release.notify_one();
    let done = queued_rig.shared.board.wait_terminal(job.task_id()).await.expect("queued inherited terminal");
    assert_eq!(done.status, "completed", "{done:?}");
    assert_cwd_eq(&created_cwds(&queued_rig)[0], "/worktree", "queued inherited respawn createChild");
    assert_cwd_eq(&asked_cwds(&queued_rig)[0], "/worktree", "queued inherited respawn ask");

    // 5) Control: without a lock, tombstone respawn still inherits its remembered cwd (`/project`).
    let unlocked_rig = locked_spawn_rig("lead", None, false);
    lock(&unlocked_rig.shared.tombstones).push(remembered("s_unlocked", ""));
    let elsewhere = Caller { cwd: "/caller-elsewhere".into(), ..lead_caller };
    let respawned = unlocked_rig.runtime.handle(&json!({ "action": "spawn", "tag": "scout", "prompt": "go" }), &elsewhere).await;
    let AgentReply::Task { view, .. } = respawned else { panic!("expected unlocked respawn, got {respawned:?}") };
    let done = unlocked_rig.shared.board.wait_terminal(&view.task_id).await.expect("unlocked respawn terminal");
    assert_eq!(done.status, "completed", "{done:?}");
    assert_cwd_eq(&created_cwds(&unlocked_rig)[0], "/project", "unlocked tombstone respawn keeps remembered cwd");
    assert_cwd_eq(&asked_cwds(&unlocked_rig)[0], "/project", "unlocked tombstone respawn ask");
}
