//! `agent/pool/list`: the Agents pool the desktop host publishes, as Node builds it.
//!
//! Node reads the durable worker indexes (`store-agent-worker-rows.mjs` `listStoredAgentWorkersAsync`),
//! assembles the child and Lead rows (`store-agent-worker-pool.mjs`) and then lays the live state of
//! the daemon over them (`agent-pool-progress.mjs`, chained by `daemon-desktop-runtime.mjs`). The
//! durable side is [`PoolStore`] and the live side [`PoolLive`]; this module is the projection
//! between them, with every status word, stamp rule and row key Node's.
//!
//! A settled child row's `settledAt` is the settle identity of its outcome, fixed in the store the
//! first time a listing shows it settled ([`PoolStore::settle_identities`]) and read back from there
//! afterwards; the pool itself keeps nothing between listings.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::LazyLock;

use async_trait::async_trait;
use mixdog_core_base::rooms::ids::SESSION_ID_PATTERN;
use mixdog_core_config::workflow::ids::truthy;
use mixdog_js::JsRegex;
use mixdog_js::js_trim;
use mixdog_js::json_number;
use mixdog_js::number_to_string;
use mixdog_js::string_to_number;
use mixdog_js::time::date_parse;
use mixdog_js::to_number_of;
use mixdog_js::value_to_string;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::quiet_progress::{display_progress_stage, last_progress_at};

type Row = Map<String, Value>;

#[cfg(test)]
mod rows_tests;

const TAG_TOMBSTONE_TTL_MS: f64 = 7.0 * 24.0 * 60.0 * 60.0 * 1000.0;
const AGENT_PANE_VISIBLE_MS: f64 = 60.0 * 60.0 * 1000.0;
const TODO_STATUSES: [&str; 4] = ["pending", "in_progress", "completed", "abandoned"];
const IN_FLIGHT_STAGES: [&str; 5] = ["connecting", "requesting", "streaming", "tool_running", "cancelling"];
const SESSION_CANCEL_FIELDS: [&str; 7] = ["cancelStatus", "status", "state", "lastStatus", "stage", "outcome", "terminationReason"];

static WORKING: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r"^(?:connecting|requesting|streaming|tool[-_\s]?running|running|queued|pending|starting|cancelling)$", "i"));
static QUEUED: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^(?:queued|pending|starting|resource_wait)$", "i"));
static CANCELLED: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^(?:cancelled|canceled|killed)$", "i"));
static CANCEL_UNCONFIRMED: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^(?:cancel[-_\s]?(?:unconfirmed|pending))$", "i"));
static FAILED: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^(?:error|fail|failed|timeout)$", "i"));
static COMPLETED: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^(?:idle|done|complete|completed|success)$", "i"));
static CANCEL_PREFIX: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^cancel", "i"));
static YEAR_PREFIX: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^\d{4}-", ""));
static STORED_ID: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(SESSION_ID_PATTERN.0, SESSION_ID_PATTERN.1));

/// The header fields the pool reads of a worker session record (`WORKER_HEADER_FIELDS`).
pub const HEADER_FIELDS: [&str; 35] = [
    "owner",
    "agent",
    "sourceType",
    "ownerSessionId",
    "parentSessionId",
    "title",
    "provider",
    "model",
    "effort",
    "fast",
    "modelParameters",
    "autoEffort",
    "effortAuto",
    "createdAt",
    "updatedAt",
    "cwd",
    "clientHostPid",
    "agentTag",
    "task_id",
    "taskId",
    "turnStartedAt",
    "startedAt",
    "cancelledAt",
    "finishedAt",
    "totalInputTokens",
    "totalOutputTokens",
    "totalToolCalls",
    "todo",
    "cancelStatus",
    "status",
    "state",
    "lastStatus",
    "stage",
    "outcome",
    "terminationReason",
];

/// A listing Node's code throws on: its message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct PoolError(pub String);

/// The durable side: both worker indexes (parsed JSON, `None` when absent or malformed) and the
/// session record headers (the [`HEADER_FIELDS`] of each record; `None` without a readable record).
#[async_trait]
pub trait PoolStore: Send + Sync {
    async fn agent_index(&self) -> Option<Value>;
    async fn lead_index(&self) -> Option<Value>;
    /// Both indexes of one read: a store that builds them from one load answers both at once, so a listing loads once.
    /// `Err` when the store cannot answer with every worker row (a session that could hold one is not read): the listing
    /// fails with it, and is never one short of a worker.
    ///
    /// A store may leave out the rows `shown` says the listing leaves out, and the tombstones whose tag no child row it
    /// answers with has. It asks `shown` once its rows are read: what runs is read after them.
    async fn indexes(&self, _shown: &ShownReader<'_>) -> Result<(Option<Value>, Option<Value>), String> {
        Ok((self.agent_index().await, self.lead_index().await))
    }
    /// One answer per id, in order.
    async fn headers(&self, session_ids: &[String]) -> Vec<Option<Row>>;
    /// [`headers`](Self::headers) for the listing: `Err` when a header could not be read, which is not a session without
    /// a record.
    async fn listed_headers(&self, session_ids: &[String]) -> Result<Vec<Option<Row>>, String> {
        Ok(self.headers(session_ids).await)
    }
    /// One answer per fix, in order: the settle identity the stored row holds for its `fix.turns`-th turn, fixed and
    /// persisted from `fix.candidate` when it holds none; null when that turn has none and the stored row has started another since. An
    /// identity once fixed is never changed by a later write of the same turn, and a later turn's is always later.
    async fn settle_identities(&self, fixes: &[SettleFix]) -> Vec<Value>;
}

/// A settled row whose outcome needs its settle identity.
#[derive(Debug, Clone, PartialEq)]
pub struct SettleFix {
    pub session_id: String,
    /// The stored row's count of started turns as listed (`startedTurns`, 0 when it counted none): the outcome.
    pub turns: u64,
    /// The identity to fix when the stored row holds none for `turns`.
    pub candidate: Value,
}

/// A runtime entry of a session this daemon runs (`runtimeState`): its liveness record and whether
/// its turn holds a controller that has not been aborted.
#[derive(Debug, Clone, Default)]
pub struct RuntimeEntry {
    pub liveness: Row,
    pub controller_live: bool,
}

impl RuntimeEntry {
    /// `isTurnInFlight(entry)`.
    fn in_flight(&self) -> bool {
        if self.liveness.get("closed") == Some(&Value::Bool(true)) {
            return false;
        }
        self.controller_live || self.liveness.get("stage").and_then(Value::as_str).is_some_and(|stage| IN_FLIGHT_STAGES.contains(&stage))
    }
}

/// The live side: this daemon's own turn activity, sessions and ledger.
pub trait PoolLive: Send + Sync {
    /// `Date.now()`.
    fn now(&self) -> f64;
    /// The sessions a turn works on (`inFlightSessionActivity().working`, and those that hold their turn's run): from
    /// before the turn is counted on the row until after its end is written there, so a row outside it has ended.
    fn running(&self) -> HashSet<String>;
    /// The sessions with a running command their model waits for: a command left running alone makes no row wait.
    fn awaiting_shell(&self) -> HashSet<String>;
    /// The live session record of `session_id` (`_liveSessions.get`), when this process holds one: the header as the
    /// session holds it, shared and not copied (a list reads it for every agent row).
    fn live_session(&self, session_id: &str) -> Option<std::sync::Arc<Row>>;
    /// The request route of this child in its active turn; absent until its first send.
    fn request_route(&self, _session_id: &str) -> Option<Arc<Row>> {
        None
    }
    fn runtime_entry(&self, session_id: &str) -> Option<RuntimeEntry>;
    /// `groupUsageTokens(groups)`: owner to the ledger token known for its group.
    fn ledger_tokens(&self, groups: &[(String, Vec<String>)]) -> HashMap<String, String>;
    /// `resolveAgentStallThresholds(agent).warn * 1000`.
    fn stall_warn_ms(&self, agent: Option<&str>) -> f64;
    /// Whether this worker's latest background task result has been delivered to its conversation.
    fn delivered(&self, _session_id: &str, _task_id: Option<&str>) -> bool {
        false
    }
    /// Whether no completion notice is pending for this worker and none will ever be sent.
    fn undeliverable(&self, _session_id: &str, _task_id: Option<&str>) -> bool {
        false
    }
}

pub struct AgentPool {
    store: Arc<dyn PoolStore>,
    live: Arc<dyn PoolLive>,
}

/// `cleanValue(value)`: `String(value || '').trim()`.
fn clean_value(value: Option<&Value>) -> String {
    if !truthy(value) {
        return String::new();
    }
    value.map_or_else(String::new, |value| js_trim(&value_to_string(value)).to_owned())
}

/// `clean(value)`: `String(value ?? '').trim()`.
fn clean_nullish(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(value) => js_trim(&value_to_string(value)).to_owned(),
    }
}

/// `a || b || …`: the first truthy operand, the last one otherwise.
fn first_truthy<'a>(values: &[Option<&'a Value>]) -> Option<&'a Value> {
    values.iter().copied().find(|value| truthy(*value)).flatten().or_else(|| values.last().copied().flatten())
}

/// `a || b || … || null` as a JSON value.
fn or_null(values: &[Option<&Value>]) -> Value {
    values.iter().copied().find(|value| truthy(*value)).and_then(|value| value).cloned().unwrap_or(Value::Null)
}

fn text_or_null(text: String) -> Value {
    if text.is_empty() { Value::Null } else { Value::String(text) }
}

fn get<'a>(row: &'a Value, key: &str) -> Option<&'a Value> {
    row.as_object().and_then(|row| row.get(key))
}

fn is_stored_id(id: &str) -> bool {
    STORED_ID.is_match(id)
}

/// `positiveNumber(value, 0)`.
fn positive_number(value: Option<&Value>) -> f64 {
    let number = to_number_of(value);
    if number.is_finite() && number > 0.0 { number } else { 0.0 }
}

/// `positiveInt(value) || 0`.
fn positive_int(value: Option<&Value>) -> f64 {
    let floored = to_number_of(value).floor();
    if floored.is_finite() && floored >= 1.0 { floored } else { 0.0 }
}

fn stamp_ms(value: Option<&Value>) -> f64 {
    let positive = |n: f64| if n.is_finite() && n > 0.0 { n } else { 0.0 };
    if let Some(Value::Number(number)) = value {
        return positive(number.as_f64().unwrap_or(f64::NAN));
    }
    let text = clean_value(value);
    if text.is_empty() {
        return 0.0;
    }
    let numeric = string_to_number(&text);
    if numeric.is_finite() && numeric > 0.0 && !YEAR_PREFIX.is_match(&text) {
        return numeric;
    }
    positive(date_parse(&text))
}

/// `oneLine(value)`: whitespace runs folded to one space.
fn one_line(value: Option<&Value>) -> String {
    let text = match value {
        None | Some(Value::Null) => String::new(),
        Some(value) => value_to_string(value),
    };
    mixdog_js::js_words(&text).collect::<Vec<_>>().join(" ")
}

/// `Object.values(workers)` / the list: a worker index stores its rows either way.
fn worker_rows(index: Option<&Value>) -> Vec<Value> {
    let Some(workers) = index.and_then(|index| get(index, "workers")) else {
        return Vec::new();
    };
    match workers {
        Value::Array(rows) => rows.clone(),
        Value::Object(map) => mixdog_js::js_object_keys(map).into_iter().map(|key| map[key].clone()).collect(),
        _ => Vec::new(),
    }
}

fn status_is(pattern: &JsRegex, text: &str) -> bool {
    pattern.is_match(text)
}

/// `workerLifecycle(row)`: `status` decides, a row without one falls back to its stage.
fn lifecycle(row: &Row) -> String {
    let status = clean_value(row.get("status"));
    if status.is_empty() { clean_value(row.get("stage")) } else { status }
}

/// Whether the row itself says its agent works or waits to; a row that names no state counts as running.
fn declared_working(row: &Row) -> bool {
    let life = lifecycle(row);
    status_is(&WORKING, if life.is_empty() { "running" } else { &life }) || status_is(&QUEUED, &life)
}

/// `todoProgress(session)` over the session's `todo` record: `{ completed, total, current? }`.
/// The stored record is untrusted: a task needs an object with wording, a phase at least one task.
pub fn todo_progress(todo: Option<&Value>) -> Option<Value> {
    let record = todo.filter(|record| record.is_object() || record.is_array())?;
    let phases: Vec<Vec<(String, &str)>> = get(record, "phases")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|phase| {
            get(phase, "tasks")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|raw| raw.is_object())
                .filter_map(|raw| {
                    let content = one_line(get(raw, "content"));
                    let status = get(raw, "status").and_then(Value::as_str).filter(|status| TODO_STATUSES.contains(status)).unwrap_or("pending");
                    (!content.is_empty()).then_some((content, status))
                })
                .collect::<Vec<_>>()
        })
        .filter(|tasks| !tasks.is_empty())
        .collect();
    let tasks: Vec<&(String, &str)> = phases.iter().flatten().collect();
    if tasks.is_empty() {
        return None;
    }
    let count = |wanted: &str| tasks.iter().filter(|task| task.1 == wanted).count();
    let mut out = Row::new();
    out.insert("completed".into(), json!(count("completed")));
    out.insert("total".into(), json!(tasks.len() - count("abandoned")));
    if let Some(task) = tasks.iter().find(|task| task.1 == "in_progress") {
        out.insert("current".into(), Value::String(task.0.clone()));
    }
    Some(Value::Object(out))
}

/// `sessionUsageTotals(session)`: the counters the session persists; one it never recorded is unknown.
fn usage_totals(session: Option<&Row>) -> (Option<Value>, Option<Value>) {
    let counter = |key: &str| -> Option<f64> {
        match session?.get(key)? {
            Value::Number(number) => number.as_f64().filter(|n| n.is_finite() && *n >= 0.0),
            _ => None,
        }
    };
    let (input, output) = (counter("totalInputTokens"), counter("totalOutputTokens"));
    let usage = (input.is_some() || output.is_some()).then(|| {
        let (input, output) = (input.unwrap_or(0.0), output.unwrap_or(0.0));
        json!({ "inputTokens": json_number(input), "outputTokens": json_number(output), "totalTokens": json_number(input + output) })
    });
    (usage, counter("totalToolCalls").map(json_number))
}

fn work_stamp(source: Option<&Row>) -> f64 {
    source.map_or(0.0, |source| stamp_ms(source.get("turnStartedAt")).max(stamp_ms(source.get("startedAt"))))
}

fn cancel_stamp(source: Option<&Row>) -> f64 {
    source.map_or(0.0, |source| stamp_ms(source.get("cancelledAt")).max(stamp_ms(source.get("finishedAt"))))
}

/// `finishedAtMs(row, session)`.
fn finished_at(row: &Row, session: Option<&Row>) -> f64 {
    [cancel_stamp(Some(row)), stamp_ms(row.get("updatedAt")), cancel_stamp(session), session.map_or(0.0, |s| stamp_ms(s.get("updatedAt")))]
        .into_iter()
        .find(|stamp| *stamp != 0.0)
        .unwrap_or(0.0)
}

struct Cancel {
    status: String,
    at: f64,
}

fn cancel_state(source: Option<&Row>) -> Option<Cancel> {
    let source = source?;
    let statuses: Vec<String> = SESSION_CANCEL_FIELDS.iter().map(|key| clean_value(source.get(*key))).filter(|status| !status.is_empty()).collect();
    let status =
        statuses.iter().find(|status| status_is(&CANCEL_UNCONFIRMED, status)).or_else(|| statuses.iter().find(|status| status_is(&CANCELLED, status)))?;
    Some(Cancel { status: status.clone(), at: cancel_stamp(Some(source)) })
}

/// `effectiveCancel(row, session)`: the cancel that still holds across the index row and the header. A row's own holds when
/// the row counts its turns: counting a turn takes the cancel of the one before off the row.
fn effective_cancel(row: &Row, session: Option<&Row>) -> Option<Cancel> {
    let row_cancel = cancel_state(Some(row));
    let session_cancel = cancel_state(session);
    let unconfirmed = |cancel: &Option<Cancel>| cancel.as_ref().is_some_and(|cancel| status_is(&CANCEL_UNCONFIRMED, &cancel.status));
    let row_decides = row_cancel.is_some() && (unconfirmed(&row_cancel) || !unconfirmed(&session_cancel));
    let cancel = if row_decides { row_cancel } else { session_cancel }?;
    if row_decides && row.get("startedTurns").is_some() {
        return Some(cancel);
    }
    let newer_work = cancel.at > 0.0 && work_stamp(Some(row)).max(work_stamp(session)) > cancel.at;
    (!newer_work).then_some(cancel)
}

fn cancel_stage(cancel: &Cancel, declared_stage: &str) -> String {
    if status_is(&CANCEL_PREFIX, declared_stage) || status_is(&CANCELLED, declared_stage) { declared_stage.to_owned() } else { cancel.status.clone() }
}

fn pane_visible(finished_at: f64, now: f64) -> bool {
    finished_at.is_nan() || finished_at <= 0.0 || now - finished_at < AGENT_PANE_VISIBLE_MS
}

/// Reads what one listing can show; the first call decides it.
pub type ShownReader<'a> = dyn Fn() -> Arc<Shown> + Send + Sync + 'a;

/// What a listing can show, by one reading of what runs and of the clock.
pub struct Shown {
    running: HashSet<String>,
    now: f64,
}

impl Shown {
    pub fn new(running: HashSet<String>, now: f64) -> Self {
        Self { running, now }
    }

    /// Whether a listing can show this Lead row, whatever its header says: not once the row holds its own end past the
    /// pane's hour and nothing runs its session.
    pub fn lead(&self, row: &Row) -> bool {
        pane_visible(finished_at(row, None), self.now) || self.running.contains(&clean_value(row.get("sessionId")))
    }

    /// [`Self::lead`] of a child row, which is listed past the hour while it reads as working or its cancel is unconfirmed.
    pub fn child(&self, row: &Row) -> bool {
        self.lead(row) || declared_working(row) || cancel_state(Some(row)).is_some_and(|cancel| status_is(&CANCEL_UNCONFIRMED, &cancel.status))
    }
}

fn owner_session_id(row: &Row, session: Option<&Row>) -> Value {
    let session_get = |key: &str| session.and_then(|session| session.get(key));
    text_or_null(clean_value(first_truthy(&[
        row.get("ownerSessionId"),
        session_get("ownerSessionId"),
        row.get("parentSessionId"),
        session_get("parentSessionId"),
    ])))
}

fn parent_session_id(row: &Row, session: Option<&Row>) -> Value {
    let session_get = |key: &str| session.and_then(|session| session.get(key));
    text_or_null(clean_value(first_truthy(&[
        row.get("parentSessionId"),
        session_get("parentSessionId"),
        row.get("ownerSessionId"),
        session_get("ownerSessionId"),
    ])))
}

fn lower(value: Option<&Value>) -> String {
    clean_value(value).to_lowercase()
}

fn tombstone_key(row: &Row) -> String {
    let parent = clean_nullish(first_truthy(&[row.get("parentSessionId"), row.get("ownerSessionId")]));
    let tag = clean_nullish(row.get("tag"));
    if parent.is_empty() { format!("{}\0{tag}", number_to_string(positive_int(row.get("clientHostPid")))) } else { format!("session:{parent}\0{tag}") }
}

fn find_tombstone<'a>(work: &Row, tombstones: &'a HashMap<String, Row>) -> Option<&'a Row> {
    let tag = clean_nullish(first_truthy(&[work.get("tag"), work.get("agentTag")]));
    let parent = clean_nullish(first_truthy(&[work.get("parentSessionId"), work.get("ownerSessionId")]));
    (!parent.is_empty())
        .then(|| tombstones.get(&format!("session:{parent}\0{tag}")))
        .flatten()
        .or_else(|| tombstones.get(&format!("{}\0{tag}", number_to_string(positive_int(work.get("clientHostPid"))))))
}

fn tombstone_blocks(work: &Row, tombstone: Option<&Row>) -> bool {
    let reaped_at = stamp_ms(tombstone.and_then(|tombstone| tombstone.get("reapedAt")));
    reaped_at != 0.0 && stamp_ms(work.get("createdAt")).max(stamp_ms(work.get("turnStartedAt"))) <= reaped_at
}

/// The moment the stored row says its latest turn settled (the later of `finishedAt` and
/// `cancelledAt`); null when the row carries neither.
fn settled_at(row: &Row) -> Value {
    let finished = row.get("finishedAt");
    let cancelled = row.get("cancelledAt");
    let latest = if stamp_ms(cancelled) > stamp_ms(finished) { cancelled } else { finished };
    if stamp_ms(latest) > 0.0 { or_null(&[latest]) } else { Value::Null }
}

/// `idleSince` of a row this listing has no settle identity for: null while it works, else its
/// settle time or `fallback`.
fn idle_since(row: &Row, working: bool, fallback: Value) -> Value {
    if working {
        return Value::Null;
    }
    let settled = settled_at(row);
    if settled.is_null() { fallback } else { settled }
}

/// The current run's `turnStartedAt` when `working`: a stored stamp from an already-settled turn
/// (`<= settled_at`) belongs to the previous run and is left out so the new run starts fresh.
fn active_turn_started(row: &Row, working: bool) -> Value {
    if !working {
        return Value::Null;
    }
    let turn = row.get("turnStartedAt");
    if stamp_ms(turn) > stamp_ms(Some(&settled_at(row))) { or_null(&[turn]) } else { Value::Null }
}

type Headers = HashMap<String, Option<Row>>;

struct Assembly<'a> {
    now: f64,
    running: &'a HashSet<String>,
    headers: &'a Headers,
    live: &'a dyn PoolLive,
    fixes: Vec<SettleFix>,
    settled_before_work: HashMap<String, f64>,
}

impl Assembly<'_> {
    fn header(&self, session_id: &str) -> Option<&Row> {
        self.headers.get(session_id).and_then(Option::as_ref)
    }

    /// A working row's last settle time, kept so the live turn start ignores an older ask.
    fn note_settled_before_work(&mut self, session_id: &str, row: &Row, working: bool) {
        if !working {
            return;
        }
        let settled = stamp_ms(Some(&settled_at(row)));
        if settled > 0.0 {
            self.settled_before_work.insert(session_id.to_owned(), settled);
        }
    }

    /// The settle identity a settled row would get now, asked of the store as one of the listing's fixes: its settle
    /// time, else `fallback`, when later than its turn's start, else now.
    fn settle_candidate(&mut self, session_id: &str, row: &Row, fallback: Value) -> Value {
        let begun = stamp_ms(row.get("turnStartedAt"));
        let candidate = [settled_at(row), fallback]
            .into_iter()
            .find(|at| stamp_ms(Some(at)) > begun)
            .unwrap_or_else(|| iso(self.now).map_or_else(|| json_number(self.now), Value::String));
        let turns = row.get("startedTurns").and_then(Value::as_u64).unwrap_or(0);
        self.fixes.push(SettleFix { session_id: session_id.to_owned(), turns, candidate: candidate.clone() });
        candidate
    }

    fn project_child(&mut self, row: &Value) -> Option<Row> {
        let row = row.as_object()?;
        if lower(row.get("agent")) == "lead" {
            return None;
        }
        let session_id = clean_value(row.get("sessionId"));
        let tag = clean_value(row.get("tag"));
        if session_id.is_empty() || tag.is_empty() || !is_stored_id(&session_id) {
            return None;
        }
        let session = self.header(&session_id).cloned();
        let session = session.as_ref();
        let session_get = |key: &str| session.and_then(|session| session.get(key));
        let todo = todo_progress(session_get("todo"));
        let declared_status = Some(clean_value(row.get("status"))).filter(|s| !s.is_empty()).unwrap_or_else(|| "running".into());
        let declared_stage =
            Some(clean_value(first_truthy(&[row.get("stage"), row.get("status")]))).filter(|s| !s.is_empty()).unwrap_or_else(|| "running".into());
        let life = lifecycle(row);
        let declared_working = declared_working(row);
        let cancel = effective_cancel(row, session);
        let working = cancel.is_none()
            && (self.running.contains(&session_id) || (declared_working && self.live.runtime_entry(&session_id).is_some_and(|entry| entry.in_flight())));
        let request_route = working.then(|| self.live.request_route(&session_id)).flatten();
        let live_queue = (working && request_route.is_none())
            .then(|| self.live.runtime_entry(&session_id))
            .flatten()
            .and_then(|entry| entry.liveness.get("stage").and_then(Value::as_str).filter(|stage| status_is(&QUEUED, stage)).map(str::to_owned));
        let completed = status_is(&COMPLETED, &life);
        let unconfirmed_cancel = cancel.as_ref().is_some_and(|cancel| status_is(&CANCEL_UNCONFIRMED, &cancel.status));
        // A settled outcome: a completion, a failure or a confirmed cancel nothing runs any more.
        let outcome = !working && !unconfirmed_cancel && (cancel.is_some() || !declared_working);
        if outcome {
            if cancel.is_none() && !completed && !status_is(&FAILED, &life) {
                return None;
            }
            // A spawned row stands idle before its first turn.
            if cancel.is_none() && life.eq_ignore_ascii_case("idle") && row.get("startedTurns").is_none() && settled_at(row).is_null() {
                return None;
            }
            if !pane_visible(finished_at(row, session), self.now) {
                return None;
            }
        }
        let mut shown_status = declared_status.clone();
        let mut shown_stage = declared_stage.clone();
        if let Some(cancel) = &cancel {
            shown_status = cancel.status.clone();
            shown_stage = cancel_stage(cancel, &declared_stage);
        } else if let Some(stage) = live_queue {
            shown_status = "queued".into();
            shown_stage = stage;
        } else if working {
            if !declared_working || status_is(&QUEUED, &declared_status) || status_is(&QUEUED, &declared_stage) {
                shown_status = "running".into();
                shown_stage = "running".into();
            }
        } else if declared_working {
            shown_status = "unknown".into();
            shown_stage = "unknown".into();
        } else if completed {
            shown_status = "completed".into();
            shown_stage = "completed".into();
        }
        let failed = status_is(&FAILED, &life);
        let mut out = Row::new();
        out.insert("tag".into(), json!(tag));
        out.insert("sessionId".into(), json!(session_id));
        out.insert("ownerSessionId".into(), owner_session_id(row, session));
        out.insert("parentSessionId".into(), parent_session_id(row, session));
        out.insert("title".into(), text_or_null(clean_value(first_truthy(&[row.get("title"), session_get("title")]))));
        out.insert("agent".into(), text_or_null(clean_value(first_truthy(&[row.get("agent"), session_get("agent")]))));
        // The index describes launch; borrowing any of its fields can combine two routes.
        let route = request_route.as_deref().or(if working || declared_working { None } else { session });
        let route_get = |key: &str| route.and_then(|r| r.get(key));
        for key in ["provider", "model", "effort"] {
            out.insert(key.into(), text_or_null(clean_value(route_get(key))));
        }
        out.insert("fast".into(), route_get("fast").and_then(Value::as_bool).map_or(Value::Null, Value::Bool));
        if let Some(parameters) = route_get("modelParameters").filter(|v| v.as_object().is_some_and(|p| !p.is_empty())) {
            out.insert("modelParameters".into(), parameters.clone());
        }
        // The pin is the saved route's: named only while the row shows that route's provider and model.
        let pinned = session
            .filter(|saved| ["provider", "model"].iter().all(|key| saved.get(*key) == route_get(key)))
            .and_then(|saved| saved.get("account"))
            .and_then(Value::as_str)
            .filter(|account| !account.is_empty());
        if let Some(account) = pinned {
            out.insert("account".into(), json!(account));
        }
        if let Some(request) = &request_route {
            out.insert("routeObserved".into(), Value::Bool(true));
            // A header for another route (e.g. during a hop) cannot describe this request's Auto setting.
            if let Some(saved) = session.filter(|saved| ["provider", "model"].iter().all(|key| saved.get(*key) == request.get(*key))) {
                mixdog_ai::effort::EffortAuto::carry_field_map(saved, &mut out);
            }
        } else if let Some(r) = route {
            mixdog_ai::effort::EffortAuto::carry_field_map(r, &mut out);
        }
        out.insert("status".into(), json!(shown_status));
        out.insert("stage".into(), json!(shown_stage));
        if working && row.get("awaitingUser").and_then(Value::as_str) == Some("approval") {
            out.insert("awaitingUser".into(), json!("approval"));
        }
        if !working && row.get("released") == Some(&Value::Bool(true)) {
            out.insert("released".into(), Value::Bool(true));
        }
        if !working && failed {
            let reason = clean_value(row.get("failureReason"));
            if !reason.is_empty() {
                out.insert("failureReason".into(), Value::String(reason));
            }
        }
        self.note_settled_before_work(&session_id, row, working);
        out.insert("startedAt".into(), or_null(&[row.get("startedAt"), row.get("createdAt"), session_get("createdAt")]));
        out.insert("turnStartedAt".into(), active_turn_started(row, working));
        out.insert("createdAt".into(), or_null(&[row.get("createdAt"), session_get("createdAt")]));
        out.insert("updatedAt".into(), or_null(&[row.get("updatedAt"), session_get("updatedAt")]));
        let fallback = or_null(&[row.get("updatedAt"), session_get("updatedAt")]);
        if outcome {
            let identity = self.settle_candidate(&session_id, row, fallback);
            out.insert("idleSince".into(), identity.clone());
            out.insert("settledAt".into(), identity);
        } else {
            out.insert("idleSince".into(), idle_since(row, working, fallback));
            out.insert("settledAt".into(), Value::Null);
        }
        out.insert("reapAt".into(), or_null(&[row.get("reapAt")]));
        out.insert("cwd".into(), text_or_null(clean_value(first_truthy(&[row.get("cwd"), session_get("cwd")]))));
        out.insert("clientHostPid".into(), pid(first_truthy(&[row.get("clientHostPid"), session_get("clientHostPid")])));
        let task_id_text = clean_value(first_truthy(&[row.get("task_id"), row.get("taskId")]));
        let task_id_opt = (!task_id_text.is_empty()).then_some(task_id_text.as_str());
        if outcome {
            if self.live.delivered(&session_id, task_id_opt) {
                out.insert("delivered".into(), Value::Bool(true));
            } else if self.live.undeliverable(&session_id, task_id_opt) {
                out.insert("undeliverable".into(), Value::Bool(true));
            }
        }
        out.insert("taskId".into(), text_or_null(task_id_text));
        let (usage, tool_calls) = usage_totals(session);
        out.insert("usage".into(), usage.unwrap_or(Value::Null));
        out.insert("toolCalls".into(), tool_calls.unwrap_or(Value::Null));
        if let Some(todo) = todo {
            out.insert("todo".into(), todo);
        }
        Some(out)
    }

    fn project_lead(&mut self, row: &Value) -> Option<Row> {
        let row = row.as_object()?;
        let session_id = clean_value(row.get("sessionId"));
        if session_id.is_empty() || !is_stored_id(&session_id) {
            return None;
        }
        let header = self.header(&session_id).cloned();
        let owner_is_agent = header.as_ref().is_some_and(mixdog_store::agent_mode::is_agent_owner);
        let agent = lower(header.as_ref().and_then(|header| header.get("agent")));
        if owner_is_agent || (!agent.is_empty() && agent != "lead") {
            return None;
        }
        let life = lifecycle(row);
        let declared_status = if life.is_empty() { "idle".to_owned() } else { life };
        let declared_working = status_is(&WORKING, &declared_status);
        let cancel = effective_cancel(row, None);
        let working = cancel.is_none() && self.running.contains(&session_id);
        if !working && !pane_visible(finished_at(row, None), self.now) {
            return None;
        }
        let shown = if let Some(cancel) = &cancel {
            cancel.status.clone()
        } else if working {
            if declared_working { declared_status } else { "running".into() }
        } else if declared_working {
            "unknown".into()
        } else {
            declared_status
        };
        let mut out = Row::new();
        out.insert("tag".into(), json!(format!("lead:{session_id}")));
        out.insert("sessionId".into(), json!(session_id));
        out.insert("ownerSessionId".into(), json!(session_id));
        out.insert("parentSessionId".into(), Value::Null);
        out.insert("agent".into(), json!("lead"));
        for key in ["provider", "model", "effort"] {
            out.insert(key.into(), text_or_null(clean_value(row.get(key))));
        }
        out.insert("fast".into(), Value::Bool(row.get("fast") == Some(&Value::Bool(true))));
        mixdog_ai::effort::EffortAuto::carry_field_map(row, &mut out);
        out.insert("status".into(), json!(shown));
        out.insert("stage".into(), json!(shown));
        self.note_settled_before_work(&session_id, row, working);
        out.insert("startedAt".into(), or_null(&[row.get("startedAt"), row.get("createdAt")]));
        out.insert("turnStartedAt".into(), active_turn_started(row, working));
        out.insert("createdAt".into(), or_null(&[row.get("createdAt")]));
        out.insert("updatedAt".into(), or_null(&[row.get("updatedAt")]));
        out.insert("idleSince".into(), idle_since(row, working, or_null(&[row.get("updatedAt")])));
        out.insert("cwd".into(), text_or_null(clean_value(row.get("cwd"))));
        out.insert("clientHostPid".into(), pid(row.get("clientHostPid")));
        out.insert("taskId".into(), text_or_null(clean_value(first_truthy(&[row.get("task_id"), row.get("taskId")]))));
        let (usage, tool_calls) = usage_totals(header.as_ref());
        out.insert("usage".into(), usage.unwrap_or(Value::Null));
        out.insert("toolCalls".into(), tool_calls.unwrap_or(Value::Null));
        Some(out)
    }

    /// A child row is a projection of its Lead: once the Lead's row is gone it is dropped, unless
    /// it is still working or its owner is not a Lead conversation.
    fn prune_orphans(&self, by_session: &mut Row, live_leads: &HashSet<String>) {
        let snapshot: Vec<(String, Row)> = by_session.iter().filter_map(|(id, row)| row.as_object().map(|row| (id.clone(), row.clone()))).collect();
        for (session_id, row) in snapshot {
            if lower(row.get("agent")) == "lead" {
                continue;
            }
            let owner = clean_value(row.get("ownerSessionId"));
            if owner.is_empty() || live_leads.contains(&owner) {
                continue;
            }
            let header = self.header(&owner);
            let lead_conversation = header.is_some_and(|header| {
                !mixdog_store::agent_mode::is_agent_owner(header) && (lower(header.get("agent")) == "lead" || lower(header.get("sourceType")) == "lead")
            });
            if !lead_conversation || status_is(&WORKING, &lifecycle(&row)) {
                continue;
            }
            by_session.shift_remove(&session_id);
        }
    }
}

fn sort_by_start_then_tag(rows: &mut Vec<Value>) {
    let start = |row: &Value| {
        let parsed = date_parse(&if truthy(get(row, "startedAt")) { string_of(get(row, "startedAt")) } else { String::new() });
        if parsed.is_nan() { 0.0 } else { parsed }
    };
    mixdog_js::js_sort_by(rows, |left, right| {
        let by_time = start(left) - start(right);
        if by_time != 0.0 {
            return by_time;
        }
        match mixdog_js::locale_compare(&clean_nullish(get(left, "tag")), &clean_nullish(get(right, "tag"))) {
            std::cmp::Ordering::Less => -1.0,
            std::cmp::Ordering::Equal => 0.0,
            std::cmp::Ordering::Greater => 1.0,
        }
    });
}

/// `positiveNumber(value, 0) || null`.
fn pid(value: Option<&Value>) -> Value {
    let number = positive_number(value);
    if number == 0.0 { Value::Null } else { json_number(number) }
}

impl AgentPool {
    pub fn new(store: Arc<dyn PoolStore>, live: Arc<dyn PoolLive>) -> Self {
        Self { store, live }
    }

    /// `listStoredAgentWorkersAsync` laid over by the daemon's live state, rows in Node's order.
    pub async fn list(&self) -> Result<Vec<Value>, PoolError> {
        // The indexes keep rows long after a listing stops showing them: neither those nor their headers are read. One reading
        // of what runs decides that and what the rows show: a turn that starts while the headers are read is the next listing's.
        let read = std::sync::OnceLock::new();
        let shown = || Arc::clone(read.get_or_init(|| Arc::new(Shown::new(self.live.running(), self.live.now()))));
        let (agent_index, lead_index) = self.store.indexes(&shown).await.map_err(PoolError)?;
        let shown = shown();
        let (running, now) = (&shown.running, shown.now);
        let mut child_rows = worker_rows(agent_index.as_ref());
        child_rows.retain(|row| row.as_object().is_none_or(|row| shown.child(row)));
        let mut ids: Vec<String> = Vec::new();
        // Order kept by the Vec, membership by the set: a pool of a thousand rows is not scanned once per row.
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut want = |ids: &mut Vec<String>, id: String| {
            if !id.is_empty() && seen.insert(id.clone()) {
                ids.push(id);
            }
        };
        for row in &child_rows {
            want(&mut ids, clean_value(get(row, "sessionId")));
        }
        for row in worker_rows(lead_index.as_ref()) {
            let id = clean_value(get(&row, "sessionId"));
            if is_stored_id(&id) && row.as_object().is_none_or(|row| shown.lead(row)) {
                want(&mut ids, id);
            }
        }
        let mut headers = Headers::new();
        for (id, header) in ids.iter().zip(self.store.listed_headers(&ids).await.map_err(PoolError)?) {
            headers.insert(id.clone(), header);
        }
        let mut owners: Vec<String> = Vec::new();
        for row in &child_rows {
            let Some(object) = row.as_object() else { continue };
            let header = headers.get(&clean_value(object.get("sessionId"))).and_then(Option::as_ref);
            if let Value::String(owner) = owner_session_id(object, header) {
                want(&mut owners, owner);
            }
        }
        owners.retain(|owner| !headers.contains_key(owner));
        for (id, header) in owners.iter().zip(self.store.listed_headers(&owners).await.map_err(PoolError)?) {
            headers.insert(id.clone(), header);
        }
        let (mut rows, fixes, settled_before_work) = self.assemble(&child_rows, agent_index.as_ref(), lead_index.as_ref(), running, now, &headers)?;
        if !fixes.is_empty() {
            let fixed: HashMap<String, Value> = fixes.iter().map(|fix| fix.session_id.clone()).zip(self.store.settle_identities(&fixes).await).collect();
            for row in rows.iter_mut().filter_map(Value::as_object_mut) {
                if let Some(identity) = fixed.get(&clean_value(row.get("sessionId"))) {
                    row.insert("settledAt".into(), identity.clone());
                    if !identity.is_null() {
                        row.insert("idleSince".into(), identity.clone());
                    }
                }
            }
        }
        Ok(self.lay_live(rows, &settled_before_work))
    }

    #[allow(clippy::type_complexity)]
    fn assemble(
        &self,
        child_rows: &[Value],
        agent_index: Option<&Value>,
        lead_index: Option<&Value>,
        running: &HashSet<String>,
        now: f64,
        headers: &Headers,
    ) -> Result<(Vec<Value>, Vec<SettleFix>, HashMap<String, f64>), PoolError> {
        let mut by_id: HashMap<String, &Value> = HashMap::new();
        for row in child_rows {
            if row.is_null() {
                return Err(PoolError("Cannot read properties of null (reading 'sessionId')".into()));
            }
            by_id.insert(clean_value(get(row, "sessionId")), row);
        }
        let tombstones = agent_index.and_then(|index| get(index, "tombstones")).map(tombstone_rows).unwrap_or_default();
        let tombstones: HashMap<String, Row> =
            tombstones.into_iter().filter(|row| stamp_ms(row.get("reapedAt")) >= now - TAG_TOMBSTONE_TTL_MS).map(|row| (tombstone_key(&row), row)).collect();
        let header_of = |id: &str| headers.get(id).and_then(Option::as_ref);
        let is_reaped = |session_id: &str| {
            let header = header_of(session_id);
            let row = by_id.get(session_id).and_then(|row| row.as_object());
            let mut work = header.cloned().unwrap_or_default();
            if let Some(row) = row {
                for (key, value) in row {
                    work.insert(key.clone(), value.clone());
                }
            }
            let empty = Row::new();
            let (row_ref, header_ref) = (row.unwrap_or(&empty), header);
            work.insert("parentSessionId".into(), parent_session_id(row_ref, header_ref));
            work.insert("ownerSessionId".into(), owner_session_id(row_ref, header_ref));
            let header_get = |key: &str| header.and_then(|header| header.get(key));
            for key in ["clientHostPid", "createdAt", "turnStartedAt"] {
                match first_truthy(&[row_ref.get(key), header_get(key)]) {
                    Some(value) => work.insert(key.into(), value.clone()),
                    None => work.shift_remove(key),
                };
            }
            tombstone_blocks(&work, find_tombstone(&work, &tombstones))
        };
        let mut pass = Assembly { now, running, headers, live: &*self.live, fixes: Vec::new(), settled_before_work: HashMap::new() };
        let mut by_session = Row::new();
        for row in child_rows.iter().filter(|row| !is_reaped(&clean_value(get(row, "sessionId")))) {
            if let Some(projected) = pass.project_child(row) {
                let id = clean_value(projected.get("sessionId"));
                by_session.insert(id, Value::Object(projected));
            }
        }
        let mut live_leads = HashSet::new();
        for row in worker_rows(lead_index) {
            let Some(projected) = pass.project_lead(&row) else { continue };
            let id = clean_value(projected.get("sessionId"));
            live_leads.insert(id.clone());
            by_session.insert(id, Value::Object(projected));
        }
        pass.prune_orphans(&mut by_session, &live_leads);
        let mut rows: Vec<Value> = by_session.into_iter().map(|(_, row)| row).collect();
        sort_by_start_then_tag(&mut rows);
        Ok((rows, pass.fixes, pass.settled_before_work))
    }

    /// `withLiveTodo`, `withLiveUsage`, `withLedgerToken` and `withTurnProgress`, in Node's order.
    fn lay_live(&self, rows: Vec<Value>, settled_before_work: &HashMap<String, f64>) -> Vec<Value> {
        let mut rows: Vec<Row> = rows.into_iter().filter_map(|row| if let Value::Object(row) = row { Some(row) } else { None }).collect();
        let sessions: Vec<Option<std::sync::Arc<Row>>> = rows.iter().map(|row| self.live_of(row)).collect();
        for (row, live) in rows.iter_mut().zip(&sessions) {
            let Some(live) = live else { continue };
            row.shift_remove("todo");
            if let Some(todo) = todo_progress(live.get("todo")) {
                row.insert("todo".into(), todo);
            }
        }
        for (row, live) in rows.iter_mut().zip(&sessions) {
            let Some(live) = live else { continue };
            let (usage, tool_calls) = usage_totals(Some(live));
            if let Some(usage) = usage {
                row.insert("usage".into(), usage);
            }
            if let Some(tool_calls) = tool_calls {
                row.insert("toolCalls".into(), tool_calls);
            }
        }
        let mut groups: Vec<(String, Vec<String>)> = Vec::new();
        for row in &rows {
            let (owner, id) = (clean_member(row.get("ownerSessionId")), clean_member(row.get("sessionId")));
            let (Some(owner), Some(id)) = (owner, id) else { continue };
            let at = groups.iter().position(|(name, _)| *name == owner).unwrap_or_else(|| {
                groups.push((owner.clone(), vec![owner.clone()]));
                groups.len() - 1
            });
            if !groups[at].1.contains(&id) {
                groups[at].1.push(id);
            }
        }
        let tokens = self.live.ledger_tokens(&groups);
        for row in &mut rows {
            let token = row.get("ownerSessionId").and_then(Value::as_str).and_then(|owner| tokens.get(owner));
            if let Some(token) = token {
                row.insert("ledgerToken".into(), Value::String(token.clone()));
            }
        }
        let awaiting = self.live.awaiting_shell();
        rows.into_iter().map(|row| Value::Object(self.with_progress(row, &awaiting, settled_before_work))).collect()
    }

    fn live_of(&self, row: &Row) -> Option<std::sync::Arc<Row>> {
        row.get("sessionId").and_then(Value::as_str).filter(|id| !id.is_empty()).and_then(|id| self.live.live_session(id))
    }

    fn with_progress(&self, mut row: Row, awaiting: &HashSet<String>, settled_before_work: &HashMap<String, f64>) -> Row {
        let session_id = row.get("sessionId").and_then(Value::as_str).unwrap_or("").to_owned();
        let entry = self.live.runtime_entry(&session_id).filter(RuntimeEntry::in_flight);
        let Some(entry) = entry else {
            if !session_id.is_empty() && awaiting.contains(&session_id) {
                row.insert("awaitingTask".into(), json!("background"));
            }
            return row;
        };
        let liveness = &entry.liveness;
        let number = |key: &str| {
            let value = to_number_of(liveness.get(key));
            if value.is_nan() || value == 0.0 { 0.0 } else { value }
        };
        let stage = liveness.get("stage").and_then(Value::as_str);
        let ask_started = number("askStartedAt");
        let row_start = {
            let direct = to_number_of(row.get("turnStartedAt"));
            if direct.is_nan() || direct == 0.0 {
                let parsed = date_parse(&string_of(row.get("turnStartedAt")));
                if parsed.is_nan() { 0.0 } else { parsed }
            } else {
                direct
            }
        };
        let prior_settled = settled_before_work.get(&session_id).copied().unwrap_or(0.0);
        if row_start == 0.0
            && ask_started > prior_settled
            && let Some(started) = iso(ask_started)
        {
            row.insert("turnStartedAt".into(), Value::String(started));
        }
        if to_number_of(liveness.get("taskWaits")) > 0.0 {
            row.insert("awaitingTask".into(), json!("wait"));
        }
        let progress_at = last_progress_at(Some(liveness));
        row.insert("progressAt".into(), if progress_at == 0.0 { Value::Null } else { json_number(progress_at) });
        row.insert("progressStage".into(), display_progress_stage(Some(liveness)).map_or(Value::Null, Value::String));
        let tool = if stage == Some("tool_running") { or_null(&[liveness.get("lastToolCall")]) } else { Value::Null };
        row.insert("progressTool".into(), tool);
        row.insert("stallWarnMs".into(), json_number(self.live.stall_warn_ms(row.get("agent").and_then(Value::as_str))));
        row
    }
}

/// `String(value)` of a possibly absent value (`undefined` reads as the text `undefined`).
fn string_of(value: Option<&Value>) -> String {
    value.map_or_else(|| "undefined".into(), value_to_string)
}

/// A truthy string member of a row (`row?.ownerSessionId`, `row.sessionId`).
fn clean_member(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_owned)
}

fn tombstone_rows(tombstones: &Value) -> Vec<Row> {
    match tombstones {
        Value::Object(map) => mixdog_js::js_object_keys(map).into_iter().filter_map(|key| map[key].as_object().cloned()).collect(),
        Value::Array(items) => items.iter().filter_map(|item| item.as_object().cloned()).collect(),
        _ => Vec::new(),
    }
}

/// `new Date(ms).toISOString()`; `None` where Node's throws (not a time).
fn iso(ms: f64) -> Option<String> {
    let fields = mixdog_js::time::local_fields_in(mixdog_js::time::Tz::UTC, ms)?;
    Some(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        fields.year, fields.month, fields.day, fields.hour, fields.minute, fields.second, fields.millisecond
    ))
}
