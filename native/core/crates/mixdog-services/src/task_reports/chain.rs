//! The pure reads of `agent-task-sessions.mjs` over a session's stored messages and its agent
//! work: where a submission's turn ended, the chain of turns an agent task started, and whether the
//! chain still waits on agent work (`runtime/shared/pending-agent-work.mjs`).

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use mixdog_js::{JsRegex, js_trim, json_parse, value_to_string};
use mixdog_tools::exec::checked_in_job;
use serde_json::{Map, Value};

const STARTING_AGENT_CALLS: [&str; 2] = ["spawn", "send"];
/// The `toolMeta` code of a result whose work went to the background: a shell job, or the call of another tool.
const SHELL_REPORT: &str = "shell-report";

fn interrupted(text: &str) -> bool {
    text.starts_with("[Request interrupted")
}

use mixdog_js::truthy_opt as truthy;

fn path<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().try_fold(value, |v, key| v.get(key))
}

fn string_at(message: &Value, keys: &[&str]) -> String {
    path(message, keys).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn part_text(part: &Value) -> String {
    match part {
        Value::String(s) => s.clone(),
        _ if part.get("type").and_then(Value::as_str) == Some("text") => part.get("text").filter(|t| truthy(Some(t))).map_or_else(String::new, value_to_string),
        _ => String::new(),
    }
}

/// `messageText`: a string, or the text parts of a content array.
pub fn message_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().map(part_text).collect(),
        _ => String::new(),
    }
}

fn content_text(message: &Value) -> String {
    message.get("content").map_or_else(String::new, message_text)
}

/// `turnStatus`.
fn turn_status(detail: &Value) -> &'static str {
    match detail.get("status").and_then(Value::as_str) {
        Some("done" | "completed") => "completed",
        Some("failed") => "failed",
        _ => "cancelled",
    }
}

/// `submissionIdsOf`: the submissions a stored user message delivered.
pub fn submission_ids_of(message: &Value) -> Vec<String> {
    if message.get("role").and_then(Value::as_str) != Some("user") {
        return Vec::new();
    }
    let strings = |keys: &[&str]| -> Vec<String> {
        path(message, keys).and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default()
    };
    let checkpoint = path(message, &["meta", "transcript", "checkpointId"]).and_then(Value::as_str).map(str::to_owned);
    checkpoint.into_iter().chain(strings(&["meta", "transcript", "submissionIds"])).chain(strings(&["meta", "submissionIds"])).collect()
}

/// How a turn ended: its status and final text, or still open.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Open,
    Ended { status: String, text: String },
}

impl Outcome {
    fn ended(status: &str, text: String) -> Self {
        Self::Ended { status: status.to_owned(), text }
    }
}

/// `outcomeFrom`: the end of the turn whose prompt is `list[start]`, read in place - its
/// completion, an interruption, or the next turn's prompt.
pub fn outcome_from(list: &[Value], start: usize) -> Outcome {
    for (index, message) in list.iter().enumerate().skip(start) {
        if let Some(completion) = path(message, &["meta", "transcript", "completion"]).filter(|c| truthy(Some(c))) {
            let status = turn_status(completion);
            let text = if status == "failed" {
                completion.get("detail").filter(|d| truthy(Some(d))).map_or_else(String::new, message_text)
            } else if message.get("role").and_then(Value::as_str) == Some("assistant") {
                content_text(message)
            } else {
                String::new()
            };
            return Outcome::ended(status, text);
        }
        if index == start || message.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        if interrupted(&content_text(message)) || !turn_name(message).is_empty() {
            return Outcome::ended("cancelled", String::new());
        }
    }
    Outcome::Open
}

/// Whether the stored message `message` took submission `run_id`.
pub(super) fn takes_submission(message: &Value, run_id: &str) -> bool {
    submission_ids_of(message).iter().any(|id| id == run_id)
}

fn taken_at(messages: &[Value], run_id: &str) -> Option<usize> {
    messages.iter().position(|message| takes_submission(message, run_id))
}

/// `submissionOutcome`: the end of the turn that took submission `run_id`; `None` when no turn
/// took it.
pub fn submission_outcome(messages: &[Value], run_id: &str) -> Option<Outcome> {
    Some(outcome_from(messages, taken_at(messages, run_id)?))
}

/// `agentTaskIdOfExecution`: the agent task an execution id names; `None` for one keyed by
/// session because its row recorded no task id.
pub fn agent_task_id_of_execution(execution_id: &str) -> Option<String> {
    let id = js_trim(execution_id);
    let Some(rest) = id.strip_prefix("restart:") else { return (!id.is_empty()).then(|| id.to_owned()) };
    (!rest.is_empty() && !rest.contains(':')).then(|| rest.to_owned())
}

/// One execution a woken turn's prompt delivered.
enum Delivered {
    /// The result of a task.
    Result(String),
    /// A quiet check-in of a background job, which still runs.
    CheckIn(String),
    /// The row names no task.
    Unnamed,
}

impl Delivered {
    fn task(&self) -> Option<&str> {
        match self {
            Self::Result(task) | Self::CheckIn(task) => Some(task),
            Self::Unnamed => None,
        }
    }
}

/// The executions the prompt row `message` delivered, `None` for a row that is no task notification.
fn delivered_by(message: &Value) -> Option<Vec<Delivered>> {
    if message.get("role").and_then(Value::as_str) != Some("user") || string_at(message, &["meta", "source"]) != "task-notification" {
        return None;
    }
    let ids: Vec<Value> = match path(message, &["meta", "transcript", "consumedExecutionIds"]) {
        Some(Value::Array(recorded)) => recorded.clone(),
        _ => path(message, &["meta", "execution", "id"]).filter(|id| truthy(Some(id))).cloned().into_iter().collect(),
    };
    let delivered = |id: &Value| {
        if !truthy(Some(id)) {
            return Delivered::Unnamed;
        }
        let id = value_to_string(id);
        match checked_in_job(&id) {
            Some(job) => Delivered::CheckIn(job.to_owned()),
            None => agent_task_id_of_execution(&id).map_or(Delivered::Unnamed, Delivered::Result),
        }
    };
    Some(ids.iter().map(delivered).collect())
}

/// `callArguments`.
fn call_arguments(call: &Value) -> Value {
    let raw = call.get("arguments").filter(|a| !a.is_null()).or_else(|| call.get("function").and_then(|f| f.get("arguments")));
    match raw {
        Some(object) if object.is_object() => object.clone(),
        raw => {
            let text = raw.filter(|r| truthy(Some(r))).map_or_else(|| "{}".to_owned(), value_to_string);
            json_parse(&text).ok().filter(|v| truthy(Some(v))).unwrap_or_else(|| Value::Object(Default::default()))
        }
    }
}

/// An answer of the chain: the submission of the turn that gave it and how it ended.
#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    pub id: String,
    pub status: String,
    pub text: String,
}

/// Whether the tool call `call` is of the agent tool.
fn calls_agent(call: &Value) -> bool {
    let name = call.get("name").filter(|n| !n.is_null()).or_else(|| call.get("function").and_then(|f| f.get("name")));
    name.is_some_and(|name| value_to_string(name) == "agent")
}

/// Adds to `starting` the calls of the assistant row `message` that start agents.
fn note_starting_calls(message: &Value, starting: &mut HashSet<String>) {
    for call in message.get("toolCalls").and_then(Value::as_array).into_iter().flatten() {
        if !calls_agent(call) {
            continue;
        }
        let arguments = call_arguments(call);
        // `type` is what a session stored before the argument was renamed holds.
        let kind =
            ["action", "type"].into_iter().find_map(|key| arguments.get(key).filter(|t| truthy(Some(t)))).map_or_else(|| "spawn".to_owned(), value_to_string);
        if STARTING_AGENT_CALLS.contains(&js_trim(&kind))
            && let Some(call_id) = call.get("id").filter(|i| truthy(Some(i)))
        {
            starting.insert(value_to_string(call_id));
        }
    }
}

/// The work the tool row `message` says its call started: the tasks of one of the `starting` calls, or the job a shell call left
/// in the background. `None` when an agent call started some and the row does not name it.
fn started_by(message: &Value, starting: &HashSet<String>) -> Option<Vec<String>> {
    if message.get("toolCallId").is_some_and(|call| starting.contains(&value_to_string(call))) {
        return match message.get("agentTaskIds").and_then(Value::as_array) {
            Some(ids) => Some(ids.iter().map(value_to_string).collect()),
            None => (message.get("toolKind").and_then(Value::as_str) == Some("error")).then(Vec::new),
        };
    }
    if string_at(message, &["toolMeta", "code"]) != SHELL_REPORT {
        return Some(Vec::new());
    }
    Some(Some(string_at(message, &["toolMeta", "executionId"])).filter(|id| !id.is_empty()).into_iter().collect())
}

/// `turnChain`'s answer.
#[derive(Clone, Debug)]
pub struct Chain {
    /// The latest turn known to be of the chain.
    pub id: String,
    /// The turn that took the submission.
    pub first: String,
    /// How `id` ended.
    pub outcome: Option<Outcome>,
    pub ambiguous: bool,
    /// The turn whose answer ends the chain: `id`, or a later one that may be the chain's when it is `ambiguous`.
    pub last: String,
    /// Every turn of the chain that recorded its end, oldest first; when it is `ambiguous`, those that may be its too.
    pub answers: Vec<Answer>,
    /// The agent tasks, background shell jobs and background tool calls the chain's turns started, and what those
    /// launched whose results it took.
    pub task_ids: HashSet<String>,
    pub busy_is_others: bool,
}

/// What the reads here use of a stored message, without the text of the turns' work. A row names its turn by the submission that
/// started it, which the core stores as `clientSubmissionId` beside the item's own id.
pub(super) fn chain_row(message: &Value) -> Value {
    let role = message.get("role").and_then(Value::as_str).unwrap_or_default();
    let ends = truthy(path(message, &["meta", "transcript", "completion"]));
    let (mut kept, user) = (vec!["role"], role == "user");
    if ends || user {
        kept.push("meta");
    }
    if (ends && role == "assistant") || (user && interrupted(&content_text(message))) {
        kept.push("content");
    }
    if role == "tool" {
        kept.extend(["toolCallId", "toolKind", "agentTaskIds"]);
        if string_at(message, &["toolMeta", "code"]) == SHELL_REPORT {
            kept.push("toolMeta");
        }
    }
    let mut row: Map<String, Value> = kept.into_iter().filter_map(|key| Some((key.to_owned(), message.get(key)?.clone()))).collect();
    let calls: Vec<Value> = message.get("toolCalls").and_then(Value::as_array).into_iter().flatten().filter(|call| calls_agent(call)).cloned().collect();
    if !calls.is_empty() {
        row.insert("toolCalls".into(), Value::Array(calls));
    }
    if let Some(transcript) = row.get_mut("meta").and_then(|meta| meta.get_mut("transcript")).and_then(Value::as_object_mut)
        && transcript.contains_key("checkpointId")
        && let Some(submission) = transcript.get("clientSubmissionId").filter(|id| id.as_str().is_some_and(|id| !id.is_empty())).cloned()
    {
        transcript.insert("checkpointId".into(), submission);
    }
    Value::Object(row)
}

/// `turnStartOf`: where the turn that took the submission stored at `list[at]` keeps its prompt; `None` when `list` starts too
/// late to tell.
fn turn_start_in(list: &[Value], at: usize) -> Option<usize> {
    if !turn_name(&list[at]).is_empty() {
        return Some(at);
    }
    for index in (0..at).rev() {
        let message = &list[index];
        if truthy(path(message, &["meta", "transcript", "completion"])) {
            return Some(at);
        }
        if message.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        if !turn_name(message).is_empty() {
            return Some(index);
        }
        if interrupted(&content_text(message)) {
            return Some(at);
        }
    }
    None
}

/// Whether `list`, the newest rows of a session, tells the chain of submission `run_id` as all its rows would: it holds the
/// start of the turn that took it, and no provenance is missing (which the work of older turns helps to tell).
pub(super) fn decides_chain(list: &[Value], run_id: &str) -> bool {
    taken_at(list, run_id).is_some_and(|at| turn_start_in(list, at).is_some())
        && turn_chain(list, run_id, &Launchers::new()).is_some_and(|chain| !chain.ambiguous)
}

fn checkpoint_of(message: &Value) -> String {
    path(message, &["meta", "transcript", "checkpointId"]).filter(|c| truthy(Some(c))).map_or_else(String::new, value_to_string)
}

/// The name of the turn a user row starts, empty for a row that starts none: its checkpoint, or for the input row of a
/// completion wake (`batch_row`: a task notification recording the executions it consumed), stamped with no checkpoint
/// until its review starts, its message id. A completion steered into a running turn records no consumed executions.
fn turn_name(message: &Value) -> String {
    if message.get("role").and_then(Value::as_str) != Some("user") {
        return String::new();
    }
    let checkpoint = checkpoint_of(message);
    let wake = string_at(message, &["meta", "source"]) == "task-notification"
        && path(message, &["meta", "transcript", "consumedExecutionIds"]).is_some_and(Value::is_array);
    if checkpoint.is_empty() && wake { string_at(message, &["meta", "transcript", "messageId"]) } else { checkpoint }
}

/// The turns after `start` outside `chain` that may be its when provenance is missing: each took a result that names no task, or
/// one of a task no turn outside the chain is known to have started.
fn possible_turns(list: &[Value], start: usize, chain: &[(usize, String)]) -> Vec<(usize, String)> {
    let (mut others, mut starting_calls) = (HashSet::<String>::new(), HashSet::<String>::new());
    let mut possible = Vec::new();
    // The turn being read, and whether it is the chain's or may be.
    let (mut turn, mut own) = ((0, String::new()), false);
    for (index, message) in list.iter().enumerate() {
        let name = turn_name(message);
        if index == start || !name.is_empty() {
            own = chain.iter().any(|(at, _)| *at == index);
            turn = (index, name);
        }
        if own {
            continue;
        }
        if index > start
            && let Some(delivered) = delivered_by(message)
            && (delivered.is_empty() || delivered.iter().any(|d| d.task().is_none_or(|task| !others.contains(task))))
        {
            own = true;
            possible.push(turn.clone());
            continue;
        }
        match message.get("role").and_then(Value::as_str) {
            Some("assistant") => note_starting_calls(message, &mut starting_calls),
            Some("tool") => others.extend(started_by(message, &starting_calls).into_iter().flatten()),
            _ => {}
        }
    }
    possible
}

/// The tasks the prompt row `message` told of; none for a row that is no task notification.
pub(super) fn told_of(message: &Value) -> Vec<String> {
    delivered_by(message).iter().flatten().filter_map(Delivered::task).map(str::to_owned).collect()
}

/// What launched each task, by its id: the task whose turn did, or the work that woke the turn; none for work a conversation's own
/// call launched.
pub type Launchers = HashMap<String, Option<String>>;

/// Whether the line of what launched `task` leads to one of `started`.
pub(super) fn launched_within(task: &str, started: &HashSet<String>, launchers: &Launchers) -> bool {
    let (mut seen, mut next) = (HashSet::new(), Some(task));
    while let Some(id) = next.filter(|id| seen.insert(*id)) {
        if started.contains(id) {
            return true;
        }
        next = launchers.get(id).and_then(Option::as_deref);
    }
    false
}

/// `turnChain`: the latest turn of the chain that submission `run_id` started, from structured
/// provenance only. `ambiguous` is set when provenance a chain decision needs is missing.
pub fn turn_chain(messages: &[Value], run_id: &str, launchers: &Launchers) -> Option<Chain> {
    let list = messages;
    let asked = taken_at(list, run_id)?;
    // The chain starts with the whole turn that took run_id, named by that turn.
    let start = turn_start_in(list, asked).unwrap_or(asked);
    let first = Some(turn_name(&list[start])).filter(|c| !c.is_empty()).unwrap_or_else(|| run_id.to_owned());
    let (mut started, mut taken, mut starting_calls) = (HashSet::<String>::new(), HashSet::<String>::new(), HashSet::<String>::new());
    let (mut at, mut id, mut in_chain, mut ambiguous) = (start, first.clone(), true, false);
    let (mut turn_at, mut turn_id) = (start, first.clone());
    let mut turns: Vec<(usize, String)> = vec![(start, first.clone())];
    for (index, message) in list.iter().enumerate().skip(start) {
        let checkpoint = if index > start { turn_name(message) } else { String::new() };
        if !checkpoint.is_empty() {
            turn_at = index;
            turn_id = checkpoint.clone();
            in_chain = false;
        }
        // A completion or check-in delivered as a turn's prompt (queue or bus wake), or steered into a running
        // turn: the turn that took word of the chain's work joins the chain, even one the user started.
        let delivered = if index > start { delivered_by(message) } else { None };
        for item in delivered.iter().flatten() {
            // A job that checked in still runs: only its result is taken.
            if let Delivered::Result(task) = item {
                if launched_within(task, &started, launchers) {
                    started.insert(task.clone());
                }
                taken.insert(task.clone());
            }
        }
        if let (Some(delivered), false) = (&delivered, in_chain) {
            if delivered.iter().filter_map(Delivered::task).any(|task| started.contains(task)) {
                in_chain = true;
                at = turn_at;
                id = turn_id.clone();
                if turns.last().map(|t| &t.1) != Some(&turn_id) {
                    turns.push((turn_at, turn_id.clone()));
                }
            } else if delivered.is_empty() || delivered.iter().any(|item| item.task().is_none()) {
                ambiguous = true;
            }
        }
        if !checkpoint.is_empty() || delivered.is_some() || !in_chain {
            continue;
        }
        match message.get("role").and_then(Value::as_str) {
            Some("assistant") => note_starting_calls(message, &mut starting_calls),
            // The completion's turn of what the turn started joins the chain.
            Some("tool") => match started_by(message, &starting_calls) {
                Some(ids) => started.extend(ids),
                None => ambiguous = true,
            },
            _ => {}
        }
    }
    if ambiguous {
        turns.extend(possible_turns(list, start, &turns));
        turns.sort_by_key(|(at, _)| *at);
    }
    // Read in place: each chain turn's outcome scan stops at that turn's end.
    let last = (turn_id != id).then(|| outcome_from(list, turn_at));
    let (mut answers, mut outcome) = (Vec::new(), None);
    for (turn, turn_name) in &turns {
        let turn_outcome = outcome_from(list, *turn);
        if *turn == at {
            outcome = Some(turn_outcome.clone());
        }
        if let Outcome::Ended { status, mut text } = turn_outcome {
            // A turn woken by a notice that said nothing more leaves the answer before it standing.
            if status == "completed"
                && js_trim(&text).is_empty()
                && let Some(standing) = answers.iter().rev().find(|answer: &&Answer| answer.status == "completed")
            {
                text.clone_from(&standing.text);
            }
            answers.push(Answer { id: turn_name.clone(), status, text });
        }
    }
    Some(Chain {
        id,
        first,
        outcome,
        ambiguous,
        last: turns.pop().map_or_else(String::new, |(_, name)| name),
        answers,
        busy_is_others: last == Some(Outcome::Open) && started.iter().all(|task| taken.contains(task)),
        task_ids: started,
    })
}

fn statuses(row: &Value) -> Vec<String> {
    let mut seen = Vec::new();
    for key in ["stage", "status"] {
        let text = row.get(key).filter(|v| truthy(Some(v))).map_or_else(String::new, |v| js_trim(&value_to_string(v)).to_owned());
        if !text.is_empty() && !seen.contains(&text) {
            seen.push(text);
        }
    }
    seen
}

// Asked of every pool row on every pending-work check: compiled once.
static CANCELLED: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static("cancel|killed|aborted|interrupted", "i"));
static TERMINAL: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static("idle|done|complete|success|closed|error|fail|cancel|killed|timeout", "i"));
static ACTIVE: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r"^(?:connecting|requesting|streaming|tool[-_\s]?running|running|queued|pending|starting|resource_wait)$", "i"));
static CANCEL_UNCONFIRMED: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"cancel[-_\s]?(?:unconfirmed|pending)|cancell?ing", "i"));

fn is_active_row(row: &Value) -> bool {
    let all = statuses(row);
    if all.is_empty() || all.iter().any(|s| CANCELLED.is_match(s)) {
        return false;
    }
    let status = row.get("status").filter(|v| truthy(Some(v))).map_or_else(String::new, |v| js_trim(&value_to_string(v)).to_owned());
    let lifecycle = if status.is_empty() { all[0].clone() } else { status };
    !TERMINAL.is_match(&lifecycle) && ACTIVE.is_match(&lifecycle)
}

fn is_cancel_unconfirmed(row: &Value) -> bool {
    statuses(row).iter().any(|s| CANCEL_UNCONFIRMED.is_match(s))
}

/// `hasPendingAgentWork`: agent work still in flight on one pool row.
pub fn has_pending_agent_work(row: &Value) -> bool {
    is_active_row(row) || is_cancel_unconfirmed(row)
}

fn text_of(row: &Value, key: &str) -> String {
    row.get(key).filter(|v| truthy(Some(v))).map_or_else(String::new, value_to_string)
}

/// `sessionsWithPendingWork`: the owner sessions with a child row still in flight.
pub fn sessions_with_pending_work(pool: &[Value]) -> HashSet<String> {
    let mut pending = HashSet::new();
    for row in pool {
        let session = text_of(row, "sessionId");
        let owner = Some(text_of(row, "ownerSessionId")).filter(|o| !o.is_empty()).unwrap_or_else(|| session.clone());
        if owner.is_empty() || session == owner {
            continue;
        }
        if has_pending_agent_work(row) {
            pending.insert(owner);
        }
    }
    pending
}

/// An agent task of this process as `pendingWorkOf` reads it.
#[derive(Clone, Debug)]
pub struct AgentTask {
    pub task_id: String,
    pub session_id: Option<String>,
    pub running: bool,
}

/// An agent result queued for a session that no turn has taken yet.
#[derive(Clone, Debug)]
pub struct Owed {
    pub text: String,
    pub meta: Value,
}

impl Owed {
    /// The agent task the result reports; `None` when it names none.
    pub fn task_id(&self) -> Option<String> {
        self.meta.get("execution_id").filter(|v| truthy(Some(v))).and_then(|v| agent_task_id_of_execution(&value_to_string(v)))
    }
}

/// `owedOf`: the results that may be the chain's of `task_ids` - its tasks' and those naming no
/// task; every one for `None` (the whole session).
pub fn owed_of<'a>(owed: &'a [Owed], task_ids: Option<&HashSet<String>>) -> Vec<&'a Owed> {
    owed.iter().filter(|r| task_ids.is_none_or(|ids| r.task_id().is_none_or(|t| ids.contains(&t)))).collect()
}

/// What `pendingWorkOf` reads of this process.
#[derive(Default)]
pub struct Pending {
    pub agent_working: HashSet<String>,
    pub owed: Vec<Owed>,
    pub pool: Vec<Value>,
    pub agent_task_owners: HashSet<String>,
    pub working: HashSet<String>,
    pub agent_tasks: Vec<AgentTask>,
}

/// `pendingWorkOf`: whether task session `session_id` still waits on agent work it handed off;
/// `task_ids` narrows it to one chain's agent tasks.
pub fn pending_work_of(session_id: &str, pending: &Pending, task_ids: Option<&HashSet<String>>) -> bool {
    if let Some(task_ids) = task_ids {
        return chain_pending_work(session_id, task_ids, pending);
    }
    if pending.agent_working.contains(session_id) || !pending.owed.is_empty() || pending.agent_task_owners.contains(session_id) {
        return true;
    }
    if sessions_with_pending_work(&pending.pool).contains(session_id) {
        return true;
    }
    pending.pool.iter().any(|row| text_of(row, "ownerSessionId") == session_id && pending.agent_task_owners.contains(&text_of(row, "sessionId")))
}

fn chain_pending_work(session_id: &str, task_ids: &HashSet<String>, pending: &Pending) -> bool {
    let sessions = closure_sessions(session_id, task_ids, pending);
    let mut session_of = HashMap::new();
    for row in &pending.pool {
        if truthy(row.get("taskId")) {
            session_of.insert(text_of(row, "taskId"), text_of(row, "sessionId"));
        }
    }
    for task in &pending.agent_tasks {
        if let Some(session) = task.session_id.as_ref().filter(|s| !s.is_empty()) {
            session_of.insert(task.task_id.clone(), session.clone());
        }
    }
    let of_chain = |task: &str| task_ids.contains(task) || session_of.get(task).is_some_and(|s| sessions.contains(s));
    if pending.owed.iter().any(|r| r.task_id().is_none_or(|t| of_chain(&t))) {
        return true;
    }
    if pending.agent_tasks.iter().any(|t| t.running && of_chain(&t.task_id)) {
        return true;
    }
    if sessions.iter().any(|s| pending.working.contains(s) || pending.agent_task_owners.contains(s)) {
        return true;
    }
    pending.pool.iter().any(|row| sessions.contains(&text_of(row, "sessionId")) && has_pending_agent_work(row))
}

/// chainClosure: the chain's tasks, the Agent sessions they run in and every Agent session under
/// one. Never the Lead - work there may be another's.
fn closure_sessions(session_id: &str, task_ids: &HashSet<String>, pending: &Pending) -> HashSet<String> {
    let mut sessions = HashSet::new();
    let eligible = |id: &str| !id.is_empty() && id != session_id;
    for task in pending.agent_tasks.iter().filter(|t| task_ids.contains(&t.task_id)) {
        if let Some(id) = task.session_id.as_deref().filter(|id| eligible(id)) {
            sessions.insert(id.to_owned());
        }
    }
    for row in pending.pool.iter().filter(|r| task_ids.contains(&text_of(r, "taskId"))) {
        let id = text_of(row, "sessionId");
        if eligible(&id) {
            sessions.insert(id);
        }
    }
    let mut grown = true;
    while grown {
        grown = false;
        for row in &pending.pool {
            let (parent, id) = (text_of(row, "parentSessionId"), text_of(row, "sessionId"));
            if sessions.contains(&parent) && eligible(&id) && sessions.insert(id) {
                grown = true;
            }
        }
    }
    sessions
}
