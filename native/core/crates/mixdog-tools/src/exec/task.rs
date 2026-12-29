//! Texts follow `task-tool.mjs` and `background-tasks.mjs` byte for byte.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::domain::process::ProcessError;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolErrorCode;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolOutput;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_protocol::JsonValue;
use mixdog_protocol::short_note::TASK_LIST;
use mixdog_protocol::short_note::TASK_VIEW;
use mixdog_protocol::short_note::names_task;
use mixdog_protocol::short_note::whole_id;
use mixdog_spawn::tasks::TaskError;

use super::jobs::ExecRuntime;
use super::jobs::Job;
use super::jobs::JobStatus;
use super::jobs::KeptJob;
use super::jobs::ReadOptions;
use crate::orch::util::spec_from_def;

/// The answer to the removed blocking `task wait`: what the model does instead.
const WAIT_REMOVED: &str = "Error: task action \"wait\" was removed. Completions and check-ins arrive automatically as a task notification that starts your next turn: say what is still running and end the turn instead of waiting.";

/// What a read shows in place of a result the conversation holds already.
pub(super) const ALREADY_GIVEN: &str = "(already given to you; task read with output:\"tail\" prints it again)";

/// One agent task of the caller as `task list` shows it (`renderBackgroundTaskList`).
#[derive(Clone, PartialEq, Debug)]
pub struct AgentTaskRow {
    pub task_id: String,
    pub operation: String,
    pub label: Option<String>,
    pub status: String,
    pub error: Option<String>,
}

/// One agent task of the caller as `task read` shows it (`renderBackgroundTask`).
#[derive(Clone, PartialEq, Debug)]
pub struct AgentTaskView {
    pub operation: String,
    /// `running`, or how it ended.
    pub status: String,
    pub text: String,
    /// `text` without the result.
    pub head: String,
    /// What its result holds beside the text (a tool call's images), given after it.
    pub images: Vec<ToolPart>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AgentTaskCancellation {
    Cancelled { operation: String },
    AlreadySettled { status: String },
    Refused { reason: String },
}

/// The agent tool's background tasks (Node's `surface: 'agent'` rows of `background-tasks.mjs`), which the `task` tool lists,
/// reads and cancels beside the shell jobs. The agent runtime owns them; `task` only asks.
#[async_trait]
pub trait AgentTasks: Send + Sync {
    /// The execution surface the tasks are listed and cancelled under, as `<surface>/<operation>`.
    fn surface(&self) -> &'static str {
        "agent"
    }
    /// The tasks `owner` started, oldest first.
    fn list(&self, owner: &mixdog_protocol::ThreadId) -> Vec<AgentTaskRow>;
    /// `None`: no such task of `owner`.
    fn view(&self, owner: &mixdog_protocol::ThreadId, task_id: &str) -> Option<AgentTaskView>;
    /// The task of `owner` that `tag` names, for a table whose rows go by tag.
    fn tagged(&self, _owner: &mixdog_protocol::ThreadId, _tag: &str) -> Option<String> {
        None
    }
    /// The actual cancellation transition, or `None` when `owner` has no such task.
    fn cancel(&self, owner: &mixdog_protocol::ThreadId, task_id: &str, reason: &str) -> Option<AgentTaskCancellation>;
    /// Whether the task's report is still to come: a read shows less than it and does not stand for it.
    fn reports_later(&self, _task_id: &str) -> bool {
        false
    }
    /// The result reached its owner: it is not announced any more.
    fn acknowledge(&self, task_id: &str);
}

/// Which sessions a session leads.
#[async_trait]
pub trait AgentLeads: Send + Sync {
    /// Whether session `agent` is an agent `lead` started, itself or through agents of its own.
    async fn leads(&self, lead: &mixdog_protocol::ThreadId, agent: &mixdog_protocol::ThreadId) -> bool;
    /// The name an agent's session goes by to its lead.
    async fn name(&self, agent: &mixdog_protocol::ThreadId) -> String {
        agent.as_str().to_owned()
    }
}

pub struct TaskTool {
    spec: ToolSpec,
    /// What a delegated agent's session is sent: the same tool with the agent's description.
    agent_spec: ToolSpec,
    runtime: Arc<ExecRuntime>,
    agent_tasks: Vec<Arc<dyn AgentTasks>>,
    leads: Option<Arc<dyn AgentLeads>>,
}

impl TaskTool {
    pub fn new(runtime: Arc<ExecRuntime>) -> Self {
        Self {
            spec: spec_from_def(include_str!("specs/task.json"), true, &[]),
            agent_spec: spec_from_def(include_str!("specs/task.agent.json"), true, &[]),
            runtime,
            agent_tasks: Vec::new(),
            leads: None,
        }
    }

    /// Lets a session see, read and cancel the shell commands of the agents it leads.
    pub fn with_leads(mut self, leads: Arc<dyn AgentLeads>) -> Self {
        self.leads = Some(leads);
        self
    }

    /// A table of tasks `task` lists, reads and cancels beside the shell jobs, after the tables given before it.
    pub fn with_agent_tasks(mut self, tasks: Arc<dyn AgentTasks>) -> Self {
        self.agent_tasks.push(tasks);
        self
    }
}

#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
fn refused(code: ToolErrorCode, text: String) -> ToolOutcome {
    Err(ToolError::new(code, text))
}

#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
fn invalid(field: &str, text: String) -> ToolOutcome {
    refused(ToolErrorCode::InvalidArgs { field: field.into(), reason: text.clone() }, text)
}

#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
fn not_found(id: &str) -> ToolOutcome {
    refused(ToolErrorCode::NotFound { target: id.into() }, format!("Error: task not found: {id}"))
}

/// An answer about background work, marked for the short form a model reads it in (`short_note`).
#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
fn seen(code: &str, id: &str, text: String) -> ToolOutcome {
    Ok(ToolOutput { parts: vec![ToolPart::Text(text)], meta: Some(serde_json::json!({ "code": code, "executionId": id })), ..ToolOutput::default() })
}

#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
fn unavailable(text: String) -> ToolOutcome {
    refused(ToolErrorCode::Unavailable { capability: "task".into(), reason: text.clone() }, text)
}

#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
async fn list(runtime: &ExecRuntime, tables: &[Arc<dyn AgentTasks>], leads: Option<&dyn AgentLeads>, ctx: &ToolContext) -> ToolOutcome {
    let mut jobs = runtime.list(&ctx.thread_id);
    jobs.extend(runtime.adopted(&ctx.thread_id));
    let agent_rows: Vec<(&str, AgentTaskRow)> =
        tables.iter().flat_map(|tasks| tasks.list(&ctx.thread_id).into_iter().map(|row| (tasks.surface(), row))).collect();
    let led = led_commands(runtime, leads, &ctx.thread_id).await;
    let shown: Vec<Arc<Job>> = jobs.iter().chain(led.iter().map(|(job, _)| job)).cloned().collect();
    let mut left = runtime.left_running(&shown, &ctx.cancel).await.into_iter();
    let mut out = vec![format!("background tasks: {}", jobs.len() + agent_rows.len() + led.len())];
    let quiet: Vec<String> = jobs
        .iter()
        .filter(|j| j.status() == JobStatus::Running && !j.survivors)
        .filter_map(|j| j.silence_note(runtime.now_ms()).map(|note| format!("- {} {note}", j.id)))
        .collect();
    // What is told of a command stands in its row's label: every reader of these rows knows no other place for it.
    let provenance = runtime.provenance();
    for (job, left) in jobs.iter().zip(left.by_ref()) {
        let left = left.map(|left| format!("left running: {left}; task cancel ends them"));
        let awaited = commands_run(job) && provenance.as_ref().and_then(|provenance| provenance.get(&job.id)).is_some_and(|work| work.awaited);
        let label = [Some(job.label()).filter(|label| !label.is_empty()), awaited.then(|| "awaited".to_owned()), left, job.out_of_reach().map(str::to_owned)]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" — ");
        let label = if label.is_empty() { String::new() } else { format!(" label={label}") };
        let error = job.failure_error().map_or(String::new(), |e| format!(" error={e}"));
        out.push(format!("- {} shell/shell {}{label}{error}", job.id, job.shown_status().as_str()));
    }
    for (surface, row) in agent_rows {
        let label = row.label.filter(|l| !l.is_empty()).map_or(String::new(), |l| format!(" label={l}"));
        let error = row.error.filter(|e| !e.is_empty()).map_or(String::new(), |e| format!(" error={e}"));
        out.push(format!("- {} {surface}/{} {}{label}{error}", row.task_id, row.operation, row.status));
    }
    for ((job, agent), left) in led.iter().zip(left) {
        let words = if job.command_ended() {
            left.map(|left| format!("left running: {left}"))
        } else {
            Some(runtime.run_words(job).unwrap_or_else(|| "queued".to_owned()))
        };
        let words = words.filter(|words| !words.is_empty()).map(|words| format!(", {words}")).unwrap_or_default();
        out.push(format!("- {} shell/shell {} label=agent {agent}{words}{}", job.id, job.shown_status().as_str(), job.label_suffix()));
    }
    if !quiet.is_empty() {
        out.push(format!("[output silence]\n{}", quiet.join("\n")));
    }
    // `listTasks`: the jobs of this thread the runtime does not hold, as their kept records say. Tasks it knows wait for none.
    let (kept, all) = runtime.kept_jobs(&ctx.thread_id, out.len() == 1, &ctx.cancel).await;
    let mut recovered: Vec<String> = kept
        .iter()
        .filter(|kept| !jobs.iter().any(|job| job.id == kept.id))
        .map(|kept| {
            let status = kept.end().map_or("state-unavailable", |end| end.status.as_str());
            let label = runtime.title(&ctx.thread_id, kept.description().as_deref(), &kept.command());
            format!("- {} shell {status} recovered=true label={label}", kept.id)
        })
        .collect();
    if !all {
        recovered.push("(the commands of an earlier run are still being looked up; list again to see them all)".to_owned());
    }
    if !recovered.is_empty() {
        out.push(format!("[recovered shell tasks]\n{}", recovered.join("\n")));
    }
    // `otherSessionShellHolders`: counts of the shell work other sessions of this runtime hold, which only they and, of an agent, its lead can cancel.
    let (foreground, background) = runtime.other_owner_shell_work(&ctx.thread_id);
    let background = background.saturating_sub(led.iter().filter(|(job, _)| !job.survivors).count());
    if foreground + background > 0 {
        out.push(format!(
            "[other sessions in this runtime] {foreground} foreground shell lease(s), {background} background shell job(s) — read-only; only their owner sessions, and an agent's lead, can cancel them."
        ));
    }
    seen(TASK_LIST, "", out.join("\n"))
}

/// Whether the command of `job` itself still runs or waits to start.
fn commands_run(job: &Job) -> bool {
    job.is_running() && !job.survivors
}

/// The background commands of the agents `lead` leads, each with its agent's name.
async fn led_commands(runtime: &ExecRuntime, leads: Option<&dyn AgentLeads>, lead: &mixdog_protocol::ThreadId) -> Vec<(Arc<Job>, String)> {
    let Some(leads) = leads else { return Vec::new() };
    let mut agents: HashMap<mixdog_protocol::ThreadId, Option<String>> = HashMap::new();
    let mut led = Vec::new();
    for job in runtime.background_elsewhere(lead) {
        if !agents.contains_key(&job.owner) {
            let name = if leads.leads(lead, &job.owner).await { Some(leads.name(&job.owner).await) } else { None };
            agents.insert(job.owner.clone(), name);
        }
        if let Some(Some(name)) = agents.get(&job.owner) {
            led.push((job, name.clone()));
        }
    }
    led
}

/// A task a caller's id names, wherever it is held.
enum Named {
    Shell(Arc<Job>),
    /// A row of a table of agent tasks or tool calls, its own id and its view.
    Row(Arc<dyn AgentTasks>, String, AgentTaskView),
    /// A job another runtime ran.
    Kept(KeptJob),
}

impl Named {
    /// The id that names this task and no other.
    fn whole_id(&self) -> String {
        let id = match self {
            Self::Shell(job) => &job.id,
            Self::Row(_, id, _) => id,
            Self::Kept(kept) => &kept.id,
        };
        whole_id(id).unwrap_or_else(|| id.clone())
    }
}

fn ambiguous<'a>(id: &str, tasks: impl Iterator<Item = &'a Named>) -> String {
    let ids: Vec<String> = tasks.map(Named::whole_id).collect();
    format!("Error: \"{id}\" names more than one task: {}. Nothing was done; use one of these ids.", ids.join(", "))
}

/// The refusal of a read or a cancel of a running command another runtime started.
#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
fn out_of_reach(id: &str, cancelling: bool) -> ToolOutcome {
    let what = if cancelling { "process control" } else { "state" };
    unavailable(format!("Error: task {what} is unavailable after restart: {id}"))
}

/// `executeTaskTool` for a task this runtime does not hold (task-tool.mjs:411-444): the record the runtime that ran it kept
/// answers for it. Nothing can control a process after a restart, so a read shows what is kept. `id`: what the caller named it by.
#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
async fn kept_task(runtime: &ExecRuntime, ctx: &ToolContext, (id, kept): (&str, KeptJob), cancelling: bool, tail: bool) -> ToolOutcome {
    match (kept.end(), cancelling) {
        (Some(end), true) => unavailable(format!("Error: task already {}: {id}", end.status.as_str())),
        (None, _) => out_of_reach(id, cancelling),
        (Some(end), false) => {
            let job = runtime.recovered_job(&kept, end, &ctx.cancel).await;
            read_task(runtime, ctx, Arc::new(job), tail, false).await
        }
    }
}

#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
fn task_completion(text: String, id: &str, status: &str) -> ToolOutcome {
    Ok(ToolOutput { parts: vec![ToolPart::Text(text)], meta: Some(mixdog_protocol::short_note::completion_meta(id, status)), ..ToolOutput::default() })
}

/// `led`: the caller leads the agent whose task it is. Its read shows the recent output and changes nothing of what the agent
/// itself has read or is still to be told.
#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
async fn read_task(runtime: &ExecRuntime, ctx: &ToolContext, job: Arc<Job>, tail: bool, led: bool) -> ToolOutcome {
    let left = runtime.left_running(std::slice::from_ref(&job), &ctx.cancel).await.pop().flatten();
    // The answer of a cancelled call may reach nobody: it shows what is there and counts for nothing, as a lead's look.
    let peek = led || ctx.cancel.is_cancelled();
    // The conversation's own record says whether the result reached it: a notice or an earlier read may not have.
    let told = if peek { None } else { runtime.config.wake.delivered(&ctx.thread_id, &job.id) };
    let owed = told == Some(false);
    let status = job.status();
    let running = status == JobStatus::Running;
    // A survivors task holds the output of its command where that was a task itself.
    let holds_result = if job.survivors { job.keeps_output() } else { !running };
    let given = told == Some(true) && holds_result && !tail;
    let tail = tail || peek;
    let pending = if !running && !tail { job.pending_completion_output(owed) } else { None };
    let body = if given {
        Some(ALREADY_GIVEN.to_owned())
    } else if job.survivors {
        Some(job.survivor_body(tail, owed))
    } else {
        pending
    }
    .unwrap_or_else(|| {
        let call = (!peek).then(|| ctx.call_id.to_string());
        job.read_output(ReadOptions { tail, terminal: !running, call, ..ReadOptions::default() })
    });
    let silence = if running && !job.survivors { job.silence_note(runtime.now_ms()) } else { None };
    let rendered = job.render_with(false, Some(&body), silence.as_deref(), left.as_deref());
    if !running && !peek {
        job.acknowledge();
        return task_completion(rendered, &job.id, status.as_str());
    }
    if running && owed && holds_result {
        return task_completion(rendered, &job.id, job.shown_status().as_str());
    }
    seen(TASK_VIEW, &job.id, rendered)
}

/// `executeTaskTool` for a task of the agent tool (`task-tool.mjs:466-514`, the non-shell branches): a read shows it, a cancel
/// stops it. A read shows a result the conversation holds already only when asked for its `tail`.
#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
fn agent_task(
    runtime: &ExecRuntime,
    tasks: &dyn AgentTasks,
    ctx: &ToolContext,
    (id, name): (&str, &str),
    view: AgentTaskView,
    action: &str,
    tail: bool,
) -> ToolOutcome {
    if action == "cancel" {
        return match tasks.cancel(&ctx.thread_id, id, "cancelled by task control") {
            Some(AgentTaskCancellation::Cancelled { operation }) => {
                seen(TASK_VIEW, id, format!("status: completed\ntask_id: {name}\ncancelled: {}/{operation}", tasks.surface()))
            }
            Some(AgentTaskCancellation::AlreadySettled { status }) => unavailable(format!("Error: task already {status}: {name}")),
            Some(AgentTaskCancellation::Refused { reason }) => unavailable(reason),
            None => not_found(name),
        };
    }
    let AgentTaskView { status, text: rendered, head, images, .. } = view;
    if status == "running" {
        return seen(TASK_VIEW, id, rendered);
    }
    // The answer of a cancelled call may reach nobody, and a report still to come tells more: neither read counts.
    let peek = ctx.cancel.is_cancelled() || tasks.reports_later(id);
    let told = if peek { None } else { runtime.config.wake.delivered(&ctx.thread_id, id) };
    // Until the conversation holds this answer its task still announces the result.
    if !peek && told != Some(false) {
        tasks.acknowledge(id);
    }
    if !tail && told == Some(true) {
        return task_completion(format!("{head}\n\n{ALREADY_GIVEN}"), id, &status);
    }
    let answer = if peek { seen(TASK_VIEW, id, rendered) } else { task_completion(rendered, id, &status) };
    answer.map(|mut output| {
        output.parts.extend(images);
        output
    })
}

/// How a cancel of one task ended (`cancelShellTaskOutcome`'s `cancelled` and `unconfirmed`;
/// the `task` tool and the structured stop answer both read it).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum CancelOutcome {
    Cancelled,
    /// The kill was delivered but the exit could not be confirmed.
    Unconfirmed,
    /// The command exited but processes it started are still alive.
    Pending,
    /// A survivors task that already ended (naturally, or by an earlier confirmed cancel): Node answers `task not found`, since
    /// neither a shell job nor a running task is left to cancel.
    NotFound,
}

pub(super) async fn cancel_job(runtime: &ExecRuntime, processes: &dyn ProcessManager, job: &Job) -> CancelOutcome {
    let outcome = cancel_outcome(runtime, processes, job).await;
    if matches!(outcome, CancelOutcome::Unconfirmed | CancelOutcome::Pending) {
        runtime.hold_unconfirmed(job);
    }
    outcome
}

/// Sends the kill of a running task's process; `false` when it could not be sent (a process that
/// just exited is not an error).
pub(super) fn send_kill(runtime: &ExecRuntime, processes: &dyn ProcessManager, job: &Job) -> bool {
    matches!(runtime.config.tasks.terminate(&job.id, processes), Ok(()) | Err(TaskError::Process(ProcessError::AlreadyExited)))
}

async fn cancel_outcome(runtime: &ExecRuntime, processes: &dyn ProcessManager, job: &Job) -> CancelOutcome {
    if job.survivors {
        return cancel_survivors(runtime, job).await;
    }
    // A command that already ended may still be handing the processes it left to a survivors task: the cancel waits for
    // that hand-off to settle, then reaches them through the successor. Node answers a cancel of a task it still retains
    // with the success text.
    if job.is_running() {
        let was_queued = job.cancel_queued();
        if !send_kill(runtime, processes, job) && !was_queued {
            return CancelOutcome::Unconfirmed;
        }
    }
    if mixdog_rt::time::timeout(runtime.kill_verify(), job.settled()).await.is_err() {
        return CancelOutcome::Unconfirmed;
    }
    // The command exited but left processes running: the cancel is confirmed only once they are gone too.
    match job.survivor_successor() {
        Some(next) if cancel_survivors(runtime, &next).await == CancelOutcome::Pending => CancelOutcome::Pending,
        Some(_) => CancelOutcome::Cancelled,
        // Settled, but what it left is not handed to a survivors task yet: reach it through the command's own tree.
        None => match &runtime.config.survivors {
            Some(watch) if watch.survivors(&job.handle).is_some() && !watch.kill(&job.handle).await => CancelOutcome::Pending,
            _ => CancelOutcome::Cancelled,
        },
    }
}

async fn cancel_survivors(runtime: &ExecRuntime, job: &Job) -> CancelOutcome {
    if !runtime.cancel_survivors_intent(job) && !job.termination_pending() {
        return CancelOutcome::NotFound;
    }
    let terminated = match &runtime.config.survivors {
        Some(watch) => watch.kill(&job.handle).await,
        None => false,
    };
    if !terminated {
        return CancelOutcome::Pending;
    }
    runtime.finish_survivors(job).await;
    CancelOutcome::Cancelled
}

#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
async fn cancel(runtime: &ExecRuntime, ctx: &ToolContext, job: Arc<Job>, name: &str) -> ToolOutcome {
    let id = job.id.clone();
    if job.owner != ctx.thread_id {
        job.cancelled_by_lead();
    }
    match cancel_job(runtime, &*ctx.processes, &job).await {
        CancelOutcome::Cancelled => seen(TASK_VIEW, &id, format!("status: completed\ntask_id: {id}\ncancelled: shell/shell")),
        CancelOutcome::Unconfirmed => seen(TASK_VIEW, &id, cancel_unconfirmed(&id)),
        CancelOutcome::Pending => seen(TASK_VIEW, &id, cancel_pending(&id)),
        CancelOutcome::NotFound => not_found(name),
    }
}

fn cancel_pending(id: &str) -> String {
    [
        "status: cancel-pending".to_owned(),
        format!("task_id: {id}"),
        "the kill was sent and the command itself exited, but processes it started are still alive. They keep being terminated and stay tracked (the folder stays held) until they are gone; re-run task cancel or task read to check again.".to_owned(),
    ]
    .join("\n")
}

fn cancel_unconfirmed(id: &str) -> String {
    [
        "status: cancel-unconfirmed".to_owned(),
        format!("task_id: {id}"),
        "the cancellation was delivered but the process has not exited yet. It stays tracked and its completion is still delivered; re-run task cancel or task read to check again.".to_owned(),
    ]
    .join("\n")
}

#[async_trait]
impl Tool for TaskTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn agent_spec(&self) -> Option<&ToolSpec> {
        Some(&self.agent_spec)
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        match guard_task_args(args) {
            Ok(args) => self.execute(ctx, args).await,
            Err(text) => invalid("args", text),
        }
    }
}

/// `describeType` (`arg-guard.mjs`): how a refusal names the type it got.
pub(crate) fn describe_type(value: &JsonValue) -> &'static str {
    match value {
        JsonValue::Null => "null",
        JsonValue::Array(_) => "array",
        JsonValue::String(_) => "string",
        JsonValue::Number(_) => "number",
        JsonValue::Bool(_) => "boolean",
        JsonValue::Object(_) => "object",
    }
}

/// Keys whose array values `normalizeStringListArgs` flattens one level and strips of blanks.
const STRING_LIST_ARG_KEYS: [&str; 15] =
    ["path", "paths", "root", "file", "files", "pattern", "patterns", "query", "regex", "needle", "glob", "file_pattern", "include", "type", "symbols"];

/// `normalizeStringListArgs` (`arg-guard.mjs`): a string-or-list argument that arrives nested, padded with blanks
/// or empty is flattened one level, stripped of its blanks and removed when nothing is left.
pub(crate) fn normalize_string_list_args(a: &mut serde_json::Map<String, JsonValue>) {
    for key in STRING_LIST_ARG_KEYS {
        let Some(JsonValue::Array(source)) = a.get(key) else { continue };
        let mut flat: Vec<JsonValue> = Vec::new();
        for entry in source {
            let items: Vec<&JsonValue> = match entry {
                JsonValue::Array(inner) => inner.iter().collect(),
                other => vec![other],
            };
            flat.extend(items.into_iter().filter(|e| !e.is_null() && !e.as_str().is_some_and(|s| mixdog_js::js_trim(s).is_empty())).cloned());
        }
        if flat == *source {
            continue;
        }
        if flat.is_empty() {
            a.shift_remove(key);
        } else {
            a.insert(key.to_owned(), JsonValue::Array(flat));
        }
    }
}

/// Whether a `task` call may change something: every action but `list`, as [`TaskTool::execute`] reads it. `read` moves the
/// output cursors and acknowledges a finished task, `cancel` stops it.
pub fn task_call_mutates(args: &JsonValue) -> bool {
    args.get("action").and_then(JsonValue::as_str).map(str::to_lowercase).as_deref() != Some("list")
}

fn task_action(value: Option<&JsonValue>) -> String {
    value.and_then(JsonValue::as_str).map(|s| mixdog_js::js_trim(s).to_ascii_lowercase()).unwrap_or_default()
}

/// `validateBuiltinArgs('task', args)` (`arg-guard.mjs`): the null drops and normalisations that come first, then
/// `guardTask`. The arguments the tool then runs with, or the refusal text.
fn guard_task_args(args: JsonValue) -> Result<JsonValue, String> {
    let JsonValue::Object(mut a) = args else {
        return Err(if args.is_null() {
            "Error: task requires arguments object (got null)".to_owned()
        } else {
            format!("Error: task arguments must be an object (got {})", describe_type(&args))
        });
    };
    a.retain(|_, v| !v.is_null());
    let action = task_action(a.get("action"));
    if action == "wait" {
        return Err(WAIT_REMOVED.to_owned());
    }
    a.shift_remove("timeout_ms");
    if action == "list" && a.get("task_id").and_then(JsonValue::as_str).is_some_and(|s| mixdog_js::js_trim(s).is_empty()) {
        a.shift_remove("task_id");
    }
    normalize_string_list_args(&mut a);
    let Some(raw_action) = a.get("action") else {
        return Err("Error: task requires explicit \"action\"".to_owned());
    };
    if !matches!(action.as_str(), "list" | "read" | "cancel" | "await" | "unawait") {
        return Err(format!(
            "Error: task arg \"action\" must be one of list|read|cancel|await|unawait (got {})",
            serde_json::to_string(raw_action).unwrap_or_default()
        ));
    }
    if let Some(key) = a.keys().find(|k| !matches!(k.as_str(), "action" | "task_id" | "output")) {
        return Err(format!("Error: task arg \"{key}\" is unsupported; use only action, task_id, and output"));
    }
    if let Some(output) = a.get("output") {
        if action != "read" {
            return Err("Error: task arg \"output\" is only valid for action=read".to_owned());
        }
        if !matches!(output.as_str(), Some("new" | "tail")) {
            return Err("Error: task arg \"output\" must be new or tail".to_owned());
        }
    }
    if action == "list" {
        return Ok(JsonValue::Object(a));
    }
    let Some(id) = a.get("task_id") else {
        return Err("Error: task requires \"task_id\"".to_owned());
    };
    if !id.as_str().is_some_and(|s| !mixdog_js::js_trim(s).is_empty()) {
        return Err(format!("Error: task arg \"task_id\" must be a non-empty string (got {})", describe_type(id)));
    }
    Ok(JsonValue::Object(a))
}

impl TaskTool {
    /// `executeTaskTool`: the handler behind the argument guard.
    #[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
    pub async fn execute(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        // `executeTaskTool` lowercases the action but, unlike the guard, does not trim it.
        let action = args.get("action").and_then(JsonValue::as_str).map(str::to_lowercase).unwrap_or_default();
        if action.is_empty() {
            return invalid("action", "Error: task action is required".into());
        }
        if action == "list" {
            return list(&self.runtime, &self.agent_tasks, self.leads.as_deref(), ctx).await;
        }
        let id = args.get("task_id").and_then(JsonValue::as_str).map(mixdog_js::js_trim).unwrap_or("");
        if id.is_empty() {
            return invalid("task_id", "Error: task_id is required".into());
        }
        if id.starts_with("sess_") {
            return invalid(
                "task_id",
                format!(
                    "Error: \"{id}\" is an agent/session id, not a background task_id. Agent tasks deliver completion notifications; use agent list/read only for manual recovery."
                ),
            );
        }
        if action == "wait" {
            return invalid("action", WAIT_REMOVED.to_owned());
        }
        // The guard trims for its check only: a padded action is refused here for every id, before the task is looked up.
        if !matches!(action.as_str(), "read" | "cancel" | "await" | "unawait") {
            let got = serde_json::to_string(&args["action"]).unwrap_or_default();
            return invalid("action", format!("Error: task action must be one of list|read|cancel|await|unawait (got {got})"));
        }
        if matches!(action.as_str(), "await" | "unawait") {
            return self.mark(ctx, id, action == "await").await;
        }
        let tail = args.get("output").and_then(JsonValue::as_str) == Some("tail");
        let mut named = self.named(ctx, id).await;
        let Some(task) = named.pop() else { return not_found(id) };
        if !named.is_empty() {
            return invalid("task_id", ambiguous(id, named.iter().chain([&task])));
        }
        match task {
            Named::Shell(job) if job.out_of_reach().is_some() => out_of_reach(id, action == "cancel"),
            Named::Shell(job) if action == "cancel" => cancel(&self.runtime, ctx, job, id).await,
            Named::Shell(job) => {
                let led = job.owner != ctx.thread_id;
                read_task(&self.runtime, ctx, job, tail, led).await
            }
            Named::Row(tasks, own, view) => agent_task(&self.runtime, tasks.as_ref(), ctx, (&own, id), view, &action, tail),
            Named::Kept(kept) => kept_task(&self.runtime, ctx, (id, kept), action == "cancel", tail).await,
        }
    }

    /// Marks the commands `ids` names as ones whose results the caller waits for, or takes the marks back. One that ended meanwhile
    /// is told as always (a mark holds until that notice is delivered), and an agent's task or a tool call is waited for anyway:
    /// neither is an error.
    #[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
    async fn mark(&self, ctx: &ToolContext, ids: &str, awaited: bool) -> ToolOutcome {
        let (mut commands, mut ended, mut always, mut refusals) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for id in ids.split(|c: char| c == ',' || c.is_whitespace()).filter(|id| !id.is_empty()) {
            let mut named = self.named(ctx, id).await;
            let Some(task) = named.pop() else {
                refusals.push(format!("Error: task not found: {id}"));
                continue;
            };
            if !named.is_empty() {
                refusals.push(ambiguous(id, named.iter().chain([&task])));
                continue;
            }
            match task {
                Named::Row(_, _, view) if view.status == "running" => always.push(id),
                Named::Row(..) => ended.push(id),
                Named::Shell(job) => commands.push((id, job.id.clone(), Some(job))),
                Named::Kept(kept) if kept.end().is_some() => ended.push(id),
                Named::Kept(kept) => commands.push((id, kept.id, None)),
            }
        }
        if commands.is_empty() && ended.is_empty() && always.is_empty() {
            return invalid("task_id", refusals.join("\n"));
        }
        let provenance = self.runtime.provenance();
        if let Some(provenance) = &provenance {
            let jobs: Vec<String> = commands.iter().map(|(_, job, _)| job.clone()).collect();
            provenance.set_awaited(&jobs, awaited).await;
        }
        let mut marked = Vec::new();
        for (id, task_id, job) in &commands {
            // Read after the mark, so none that ended before it is told of as awaited.
            let runs = match job {
                Some(job) => commands_run(job),
                None => !provenance.as_ref().and_then(|provenance| provenance.get(task_id)).is_some_and(|work| work.state.is_terminal()),
            };
            if runs { marked.push(*id) } else { ended.push(*id) }
        }
        // A bare "awaited" is read as "the wait is over", and its result told before there is one.
        let told = if awaited { "still running, awaited until its notice comes" } else { "no longer awaited" };
        let lines = [(told, marked), ("already ended, its notice comes as always", ended), ("an agent or tool call, awaited without a mark", always)];
        let told = lines.into_iter().filter(|(_, ids)| !ids.is_empty()).map(|(told, ids)| format!("{told}: {}", ids.join(", ")));
        Ok(ToolOutput { parts: vec![ToolPart::Text(told.chain(refusals).collect::<Vec<_>>().join("\n"))], ..ToolOutput::default() })
    }

    /// The shell commands `given` names of the agents the caller leads.
    async fn of_led_agents(&self, ctx: &ToolContext, given: &str) -> Vec<Named> {
        let Some(leads) = &self.leads else { return Vec::new() };
        let mut named = Vec::new();
        for job in self.runtime.named_elsewhere(&ctx.thread_id, given) {
            if leads.leads(&ctx.thread_id, &job.owner).await {
                named.push(Named::Shell(job));
            }
        }
        named
    }

    /// Every task the caller may name that `given` names: of its own conversation by its own id, its short one, or an agent's tag,
    /// and the commands of the agents it leads. One this process knows never waits for the look through the kept logs.
    async fn named(&self, ctx: &ToolContext, given: &str) -> Vec<Named> {
        let owner = &ctx.thread_id;
        let mut named: Vec<Named> = self.runtime.list(owner).into_iter().filter(|job| names_task(&job.id, given)).map(Named::Shell).collect();
        for tasks in &self.agent_tasks {
            let short = tasks.list(owner).into_iter().map(|row| row.task_id).filter(|id| id != given && names_task(id, given));
            let mut ids = vec![given.to_owned()];
            ids.extend(short.chain(tasks.tagged(owner, given).filter(|id| id != given)));
            named.extend(ids.into_iter().filter_map(|id| Some(Named::Row(tasks.clone(), id.clone(), tasks.view(owner, &id)?))));
        }
        let led = self.of_led_agents(ctx, given).await;
        let unknown = named.is_empty() && led.is_empty();
        named.extend(self.runtime.kept_named(owner, given, unknown, &ctx.cancel).await.into_iter().map(Named::Kept));
        named.extend(led);
        named
    }
}
