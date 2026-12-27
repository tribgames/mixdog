//! `agent`: spawn, send, list, close, cancel, status, read and cleanup of delegated agents. The
//! orchestration (tags, workers, admission, resume of reaped tags) belongs to the agent runtime
//! behind [`AgentPort`]; this module owns the call guards and the result rendering. The port
//! reports typed facts (a worker row says whether it is active, a job whether it is finished);
//! no status wording is classified here.

use std::sync::Arc;

use crate::orch::util::JsStr;
use async_trait::async_trait;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::tool::SurfaceKind;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_js::JsRegex;
use mixdog_protocol::JsonValue;
use mixdog_protocol::ThreadId;
use mixdog_protocol::ToolCallId;
use mixdog_protocol::TurnId;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::ports::CallerFacts;
use super::ports::HEARTBEAT_NO_HANDOFF;
use super::session::SessionPort;
use super::util::PortError;
use super::util::cancelled;
use super::util::clean;
use super::util::one_line;
use super::util::pretty;
use super::util::refused;
use super::util::spec_from_def;
use super::util::text;

const ROSTER_TAIL: usize = 5;
const ROSTER_MATCH_CAP: usize = 25;

#[derive(Clone, PartialEq, Debug, Default)]
pub struct WorkerRow {
    pub tag: String,
    pub status: Option<String>,
    /// The worker stage, `worker_stage` when the row has one.
    pub stage: Option<String>,
    pub last_progress: Option<String>,
    pub tool_silent_for: Option<String>,
    /// The "tool possibly hung" diagnostic, when that is what the row shows.
    pub hung_diagnostic: Option<String>,
    /// Working, or waiting on the user.
    pub active: bool,
    /// Sort stamp (epoch ms or ISO-8601) for the inactive tail.
    pub stamp: String,
    /// The background commands it still has running although it is idle, each its task's id and what it does.
    pub commands: Vec<String>,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct JobRow {
    pub task_id: String,
    pub kind: String,
    pub status: String,
    pub tag: Option<String>,
    pub error: Option<String>,
    /// Can never progress again.
    pub finished: bool,
    pub stamp: String,
}

/// Observed live model-response activity for a running agent task.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ResponseActivityView {
    /// Observed phase (`waiting`, `thinking`, `streaming`, `quiet`).
    pub phase: String,
    /// Compact elapsed duration in `phase` (e.g. `14s`, `3m12s`), when the phase start is known.
    pub duration: Option<String>,
    /// ISO-8601 timestamp of the last observed provider stream frame, when known.
    pub last_stream_activity_at: Option<String>,
}

/// A background task envelope (spawn/send/status/cancel ack, with or without a result).
#[derive(Clone, PartialEq, Debug, Default)]
pub struct TaskView {
    pub task_id: String,
    pub status: Option<String>,
    pub kind: Option<String>,
    pub reused: bool,
    pub respawned: bool,
    pub resumed: bool,
    pub note: Option<String>,
    pub tag: Option<String>,
    pub session_id: Option<String>,
    pub agent: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub fast: Option<bool>,
    pub worker_status: Option<String>,
    pub stage: Option<String>,
    pub worker_stage: Option<String>,
    pub last_progress: Option<String>,
    pub silent_for_secs: Option<u64>,
    pub tool_silent_for: Option<String>,
    pub watchdog: Option<String>,
    pub queued_followups: Option<u64>,
    pub diagnostic: Option<String>,
    pub response_activity: Option<ResponseActivityView>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    /// `3m12s`, with `(running)` while unfinished.
    pub elapsed: Option<String>,
    pub error: Option<String>,
    pub result: Option<TaskResult>,
    /// The background commands its agent still has running although it is idle ([`WorkerRow::commands`]).
    pub commands: Vec<String>,
}

#[derive(Clone, PartialEq, Debug)]
pub enum TaskResult {
    Content(String),
    Json(Value),
}

impl TaskResult {
    /// The authored report of a finished task, possibly empty: a string result itself, an object
    /// result's `content` string. `None` when the result carries no such string. Each reader
    /// applies its own fallback for an empty or absent report.
    pub fn content(&self) -> Option<&str> {
        match self {
            Self::Content(content) => Some(content.as_str()),
            Self::Json(value) => value.get("content").and_then(Value::as_str),
        }
    }
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct QueuedView {
    pub reused: bool,
    pub resumed: bool,
    pub tag: Option<String>,
    pub session_id: Option<String>,
    pub agent: Option<String>,
    pub queue_depth: Option<u64>,
    pub note: Option<String>,
    /// The turn that takes the message reports its completion to the caller.
    pub notifies: bool,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct ClosedView {
    pub closed: bool,
    pub tag: Option<String>,
    pub session_id: Option<String>,
    pub task_id: Option<String>,
    pub forgotten: bool,
    /// The session's record was already deleted: only its row was dropped (`sessionGone`).
    pub session_gone: bool,
    /// Why a close did not land.
    pub reason: Option<String>,
    pub note: Option<String>,
    /// The closed sessions that stay listed (`hideFailed`).
    pub hide_failed: Vec<HideFailed>,
}

/// A session whose hiding could not be saved, with the reason.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct HideFailed {
    pub session_id: String,
    pub reason: String,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct ContentView {
    pub handoff_only: bool,
    pub respawned: bool,
    pub tag: Option<String>,
    pub agent: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub content: String,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct IntegrateView {
    pub worker_id: String,
    pub tag: Option<String>,
    pub session_id: Option<String>,
    pub copy_removed: bool,
    pub touched_paths: Vec<String>,
    pub note: Option<String>,
}

#[derive(Clone, PartialEq, Debug)]
#[allow(clippy::large_enum_variant, reason = "Keep the canonical agent reply variants and TaskView by value without a per-reply allocation solely for lint.")]
pub enum AgentReply {
    Roster { workers: Vec<WorkerRow>, jobs: Vec<JobRow> },
    Task { view: TaskView, diagnostics: bool },
    Queued(QueuedView),
    Closed(ClosedView),
    Content(ContentView),
    Integrated(IntegrateView),
    Text(String),
    Json(Value),
}

pub struct AgentRequest<'a> {
    pub thread: &'a ThreadId,
    pub turn: Option<&'a TurnId>,
    pub call: &'a ToolCallId,
    pub parent_task_id: Option<&'a str>,
    /// The call's arguments without `attachments`, `attachmentParts` and `skillSelection`.
    pub args: Value,
    pub attachment_parts: Vec<Value>,
    pub cwd: &'a AbsPath,
    pub cancel: &'a CancellationToken,
}

#[async_trait]
pub trait AgentPort: Send + Sync {
    async fn execute(&self, request: AgentRequest<'_>) -> Result<AgentReply, PortError>;
}

fn strip_final_answer_wrapper(value: &str) -> String {
    let trimmed = value.js_trim();
    let re = JsRegex::new_static(r"^<final-answer\b[^>]*>(.*?)</final-answer>\s*$", "is");
    re.captures(trimmed).and_then(|c| c.get(1)).map_or_else(|| trimmed.to_owned(), |c| c.js_trim().to_owned())
}

/// `2026-11-06T01:38:16.222Z` → `2026-11-06 01:38:16Z`.
fn compact_iso(value: &str) -> String {
    let text = value.js_trim();
    if text.is_empty() {
        return String::new();
    }
    let replaced = text.replacen('T', " ", 1);
    JsRegex::new_static(r"\.\d+Z$", "").replace_all_with(&replaced, |_| "Z".to_owned())
}

const ACTIVE_RUNTIME_STAGES: [&str; 15] = [
    "connecting",
    "requesting",
    "streaming",
    "tool_running",
    "resource_wait",
    "running",
    "cancelling",
    "waiting-for-turn",
    "admitted",
    "opening",
    "counting-before-open",
    "counting-after-open",
    "starting",
    "started",
    "spawning",
];

fn is_active_stage(stage: &str) -> bool {
    ACTIVE_RUNTIME_STAGES.iter().any(|s| s.eq_ignore_ascii_case(stage))
}

fn normalize_stage_phrase(text: &str) -> String {
    text.js_trim().replace('_', " ").to_lowercase()
}

fn stamp_ms(raw: &str) -> Option<i64> {
    let text = raw.js_trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(ms) = text.parse::<i64>() {
        return (ms > 0).then_some(ms);
    }
    let parsed = mixdog_js::time::date_parse(text);
    (parsed.is_finite() && parsed > 0.0).then_some(parsed as i64)
}

fn worker_line(w: &WorkerRow) -> String {
    let status = w.status.as_deref().filter(|s| !s.is_empty()).unwrap_or("idle");
    let raw_stage = w.stage.as_deref().filter(|s| !s.is_empty());
    let stage = raw_stage.filter(|s| *s != status).map(|s| format!("/{s}")).unwrap_or_default();
    let progress = one_line(w.last_progress.as_deref().unwrap_or_default());
    let redundant = progress.is_empty()
        || progress.eq_ignore_ascii_case("unknown")
        || progress.eq_ignore_ascii_case(status)
        || raw_stage.is_some_and(|s| progress.eq_ignore_ascii_case(s));
    let summary = if redundant {
        String::new()
    } else if progress.js_len() > 60 {
        format!("  {}…", mixdog_js::slice_utf16(&progress, 59))
    } else {
        format!("  {progress}")
    };
    let silence = one_line(w.tool_silent_for.as_deref().unwrap_or_default());
    let silence = if silence.is_empty() { String::new() } else { format!("  tool_silent_for: {silence}") };
    let hung = one_line(w.hung_diagnostic.as_deref().unwrap_or_default());
    let hung = if hung.is_empty() { String::new() } else { format!("  ! {hung}") };
    let commands: String = w.commands.iter().map(|command| format!("\n  - command {command}")).collect();
    format!("- {}  {status}{stage}{summary}{silence}{hung}{commands}", w.tag)
}

fn job_line(j: &JobRow) -> String {
    let error = if j.status == "failed" { one_line(j.error.as_deref().unwrap_or_default()) } else { String::new() };
    let error = if error.is_empty() { String::new() } else { format!(" error={error}") };
    format!("- {}  {}  {}  {}{error}", j.task_id, j.kind, j.status, j.tag.as_deref().filter(|t| !t.is_empty()).unwrap_or("-"))
}

/// Inactive rows collapse to a count plus a short tail; a `tag` filter lists the matching
/// inactive rows (bounded) so a specific one can still be found.
fn inactive_section<T>(label: &str, rows: &[&T], render: fn(&T) -> String, tag_of: fn(&T) -> String, stamp_of: fn(&T) -> &str, filter: &str) -> Vec<String> {
    if rows.is_empty() {
        return Vec::new();
    }
    let needle = filter.to_lowercase();
    let matched: Option<Vec<&&T>> = (!needle.is_empty()).then(|| rows.iter().filter(|r| tag_of(r).to_lowercase().contains(&needle)).collect());
    let mut pool: Vec<&T> = match &matched {
        Some(m) => m.iter().map(|r| **r).collect(),
        None => rows.to_vec(),
    };
    pool.sort_by(|a, b| stamp_ms(stamp_of(b)).cmp(&stamp_ms(stamp_of(a))).then_with(|| stamp_of(b).cmp(stamp_of(a))));
    let take = if matched.is_some() { ROSTER_MATCH_CAP } else { ROSTER_TAIL };
    let shown: Vec<&T> = pool.into_iter().take(take).collect();
    let shown_filter = mixdog_js::js_words(filter).collect::<Vec<_>>().join(" ");
    let head = match &matched {
        Some(m) => format!("{label}: {} ({} match tag \"{shown_filter}\", showing {})", rows.len(), m.len(), shown.len()),
        None => format!("{label}: {} (latest {}; pass tag=<text> to find one)", rows.len(), shown.len()),
    };
    let mut out = vec![format!("- {head}")];
    out.extend(shown.iter().map(|r| render(r)));
    out
}

/// The roster: active workers, idle ones that left a command running, and running tasks in full; the other idle/closed workers
/// and finished tasks as counts with a bounded tail.
pub fn render_roster(workers: &[WorkerRow], jobs: &[JobRow], filter: &str) -> String {
    let mut lines = vec![format!("agents: {} · tasks: {}", workers.len(), jobs.len())];
    let (full, idle): (Vec<&WorkerRow>, Vec<&WorkerRow>) = workers.iter().partition(|w| w.active || !w.commands.is_empty());
    lines.extend(full.into_iter().map(worker_line));
    lines.extend(jobs.iter().filter(|j| !j.finished).map(job_line));
    lines.extend(inactive_section("idle/closed agents", &idle, worker_line, |w| w.tag.clone(), |w| w.stamp.as_str(), filter));
    let done: Vec<&JobRow> = jobs.iter().filter(|j| j.finished).collect();
    lines.extend(inactive_section(
        "finished tasks",
        &done,
        job_line,
        |j| j.tag.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| j.task_id.clone()),
        |j| j.stamp.as_str(),
        filter,
    ));
    if workers.is_empty() && jobs.is_empty() {
        lines.push("(no agents or tasks)".to_owned());
    }
    lines.join("\n")
}

fn put(lines: &mut Vec<String>, label: &str, value: &Option<String>) {
    if let Some(value) = value.as_deref().filter(|s| !s.is_empty()) {
        lines.push(format!("{label}: {value}"));
    }
}

/// Diagnostic lines for a running agent's observed live response phase and optional provider frame timestamp.
pub fn response_activity_lines(activity: &ResponseActivityView) -> Vec<String> {
    let phase = activity.phase.js_trim();
    if phase.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::with_capacity(2);
    match activity.duration.as_deref().map(|s| s.js_trim()).filter(|s| !s.is_empty()) {
        Some(duration) => lines.push(format!("response_phase: {phase} ({duration})")),
        None => lines.push(format!("response_phase: {phase}")),
    }
    if let Some(frame) = activity.last_stream_activity_at.as_deref().map(compact_iso).filter(|s| !s.is_empty()) {
        lines.push(format!("last_provider_frame: {frame}"));
    }
    lines
}

fn task_diagnostic_lines(v: &TaskView) -> Vec<String> {
    let mut lines = Vec::new();
    put(&mut lines, "agent", &v.agent);
    if let (Some(p), Some(m)) = (v.provider.as_deref().filter(|s| !s.is_empty()), v.model.as_deref().filter(|s| !s.is_empty())) {
        lines.push(format!("model: {p}/{m}"));
    }
    put(&mut lines, "effort", &v.effort);
    if let Some(fast) = v.fast {
        lines.push(format!("fast: {}", if fast { "on" } else { "off" }));
    }
    let raw_stage = v.stage.as_deref().filter(|s| !s.is_empty());
    let raw_status = v.worker_status.as_deref().filter(|s| !s.is_empty());
    let raw_worker_stage = v.worker_stage.as_deref().filter(|s| !s.is_empty());
    let effective_stage = match (raw_stage, raw_worker_stage) {
        (Some(s), Some(ws)) if (!is_active_stage(s) && is_active_stage(ws)) || s.eq_ignore_ascii_case("unknown") => Some(ws),
        (Some(s), _) => Some(s),
        (None, ws) => ws,
    };
    let shown_status = match (raw_status, effective_stage) {
        (None | Some("idle" | "unknown"), Some(stage)) if is_active_stage(stage) => Some("running"),
        (status, _) => status,
    };
    if effective_stage.is_some() || shown_status.is_some() {
        lines.push(format!("worker: {}/{}", shown_status.unwrap_or("unknown"), effective_stage.unwrap_or("unknown")));
    }
    let stage_norm = effective_stage.map(normalize_stage_phrase);
    if let Some(ws) = raw_worker_stage
        && effective_stage.is_none_or(|s| !s.eq_ignore_ascii_case(ws))
    {
        lines.push(format!("worker_stage: {ws}"));
    }
    let mut shown_progress: Option<String> = None;
    if let Some(lp) = v.last_progress.as_deref().filter(|s| !s.is_empty()) {
        let lp_norm = normalize_stage_phrase(lp);
        if lp_norm != "unknown" && stage_norm.as_deref() != Some(lp_norm.as_str()) {
            lines.push(format!("last_progress: {lp}"));
            shown_progress = Some(lp_norm);
        }
    }
    if let Some(activity) = v.response_activity.as_ref() {
        lines.extend(response_activity_lines(activity));
    }
    if let Some(s) = v.silent_for_secs {
        lines.push(format!("silent_for: {s}s"));
    }
    put(&mut lines, "tool_silent_for", &v.tool_silent_for);
    put(&mut lines, "watchdog", &v.watchdog);
    if let Some(n) = v.queued_followups {
        lines.push(format!("queued_followups: {n}"));
    }
    if let Some(diag) = v.diagnostic.as_deref().filter(|s| !s.is_empty()) {
        let diag_norm = normalize_stage_phrase(diag);
        if diag_norm != "unknown" && stage_norm.as_deref() != Some(diag_norm.as_str()) && shown_progress.as_deref() != Some(diag_norm.as_str()) {
            lines.push(format!("diagnostic: {diag}"));
        }
    }
    if let Some(s) = v.started_at.as_deref().map(compact_iso).filter(|s| !s.is_empty()) {
        lines.push(format!("started: {s}"));
    }
    if let Some(s) = v.finished_at.as_deref().map(compact_iso).filter(|s| !s.is_empty()) {
        lines.push(format!("finished: {s}"));
    }
    put(&mut lines, "elapsed", &v.elapsed);
    lines
}

pub fn render_task(v: &TaskView, include_diagnostics: bool) -> String {
    // A fresh spawn/send ack carries no diagnostics: they would all be "not started yet".
    let is_start_ack = !include_diagnostics && v.status.as_deref() == Some("running") && matches!(v.kind.as_deref(), Some("spawn" | "send"));
    let mut lines = vec![format!("agent task: {}", v.task_id)];
    if let Some(status) = v.status.as_deref().filter(|s| !s.js_trim().is_empty()) {
        lines.push(format!("status: {status}"));
    }
    put(&mut lines, "type", &v.kind);
    for (flag, label) in [(v.reused, "reused: true"), (v.respawned, "respawned: true"), (v.resumed, "resumed: true")] {
        if flag {
            lines.push(label.to_owned());
        }
    }
    put(&mut lines, "note", &v.note);
    if v.tag.as_deref().is_some_and(|s| !s.is_empty()) || v.session_id.as_deref().is_some_and(|s| !s.is_empty()) {
        lines.push(
            format!("target: {} {}", v.tag.as_deref().filter(|s| !s.is_empty()).unwrap_or("-"), v.session_id.as_deref().unwrap_or_default())
                .js_trim()
                .to_owned(),
        );
    }
    if !is_start_ack {
        lines.extend(task_diagnostic_lines(v));
        lines.extend(v.commands.iter().map(|command| format!("notification: command {command}")));
    }
    if let Some(error) = v.error.as_deref().filter(|s| !s.is_empty()) {
        lines.push(format!("error: {error}"));
    }
    if v.status.as_deref() == Some("running") {
        lines.push("notification: on completion".to_owned());
    }
    if let Some(result) = &v.result {
        lines.push(String::new());
        // `renderTask`: a truthy `content` is the report; an empty one prints the result as JSON.
        match result.content().filter(|content| !content.is_empty()) {
            Some(content) => lines.push(strip_final_answer_wrapper(content)),
            None => lines.push(pretty(&match result {
                TaskResult::Content(_) => Value::String(String::new()),
                TaskResult::Json(value) => value.clone(),
            })),
        }
    }
    lines.join("\n")
}

pub fn render_queued(v: &QueuedView) -> String {
    let mut lines = vec!["agent message queued".to_owned()];
    if v.reused {
        lines.push("reused: true".to_owned());
        lines.push("note: reused open session — brief queued behind running work, prior context kept; close first for a fresh session".to_owned());
    }
    if v.resumed {
        lines.push("resumed: true".to_owned());
    }
    lines.push(
        format!("target: {} {}", v.tag.as_deref().filter(|s| !s.is_empty()).unwrap_or("-"), v.session_id.as_deref().unwrap_or_default()).js_trim().to_owned(),
    );
    put(&mut lines, "agent", &v.agent);
    lines.push(format!("queueDepth: {}", v.queue_depth.unwrap_or(1)));
    put(&mut lines, "note", &v.note);
    if v.notifies {
        lines.push("notification: on completion".to_owned());
    }
    lines.join("\n")
}

pub fn render_closed(v: &ClosedView) -> String {
    let mut lines = vec![format!("agent close: {}", if v.closed { "ok" } else { "not closed" })];
    for (label, value) in [("tag", &v.tag), ("sessionId", &v.session_id), ("task_id", &v.task_id)] {
        put(&mut lines, label, value);
    }
    if v.forgotten {
        lines.push("forgotten: true".to_owned());
    }
    put(&mut lines, "reason", &v.reason);
    put(&mut lines, "note", &v.note);
    for failed in &v.hide_failed {
        lines.push(format!("not hidden: {} ({})", failed.session_id, failed.reason));
    }
    lines.join("\n")
}

pub fn render_content(v: &ContentView) -> String {
    if v.handoff_only {
        return strip_final_answer_wrapper(&v.content);
    }
    let mut header = vec![if v.respawned { "agent respawned".to_owned() } else { "agent result".to_owned() }];
    if let Some(tag) = v.tag.as_deref().filter(|s| !s.is_empty()) {
        header.push(format!("tag={tag}"));
    }
    if let Some(agent) = v.agent.as_deref().filter(|s| !s.is_empty()) {
        header.push(format!("agent={agent}"));
    }
    if let (Some(p), Some(m)) = (v.provider.as_deref().filter(|s| !s.is_empty()), v.model.as_deref().filter(|s| !s.is_empty())) {
        header.push(format!("{p}/{m}"));
    }
    format!("{}\n{}", header.join(" "), strip_final_answer_wrapper(&v.content))
}

pub fn render_integrated(v: &IntegrateView) -> String {
    let header = if v.touched_paths.is_empty() {
        if v.copy_removed { "agent integrate: no changes (copy removed)" } else { "agent integrate: no changes (copy kept)" }
    } else if v.copy_removed {
        "agent integrate: applied unstaged (copy removed)"
    } else {
        "agent integrate: applied unstaged (copy kept)"
    };
    let mut lines = vec![header.to_owned()];
    put(&mut lines, "tag", &v.tag);
    put(&mut lines, "sessionId", &v.session_id);
    if v.touched_paths.is_empty() {
        lines.push("touchedPaths: (none)".to_owned());
    } else {
        lines.push(format!("touchedPaths ({}): {}", v.touched_paths.len(), v.touched_paths.join(", ")));
    }
    if let Some(note) = v.note.as_deref().filter(|s| !s.trim().is_empty()) {
        lines.push(format!("note: {}", note.trim()));
    }
    lines.join("\n")
}

pub fn render(reply: &AgentReply, list_filter: &str) -> String {
    match reply {
        AgentReply::Roster { workers, jobs } => render_roster(workers, jobs, list_filter),
        AgentReply::Task { view, diagnostics } => render_task(view, *diagnostics),
        AgentReply::Queued(v) => render_queued(v),
        AgentReply::Closed(v) => render_closed(v),
        AgentReply::Content(v) => render_content(v),
        AgentReply::Integrated(v) => render_integrated(v),
        AgentReply::Text(t) => t.clone(),
        AgentReply::Json(v) => pretty(v),
    }
}

/// Shared validation of isolation and integrate target arguments used by both the tool boundary
/// and direct runtime dispatch.
pub fn validate_isolation_args(kind: &str, args: &Value) -> Result<(), (&'static str, &'static str)> {
    if let Some(iso) = args.get("isolation").filter(|v| !v.is_null()) {
        if kind != "spawn" {
            return Err(("isolation", "agent: isolation applies to spawn only"));
        }
        if iso.as_str() != Some("worktree") {
            return Err(("isolation", "agent: isolation must be \"worktree\""));
        }
        if !clean(args.get("cwd")).is_empty() {
            return Err(("isolation", "agent: isolation=\"worktree\" cannot be combined with cwd"));
        }
    }
    if kind == "integrate" && clean(args.get("tag")).is_empty() && clean(args.get("sessionId")).is_empty() && clean(args.get("task_id")).is_empty() {
        return Err(("tag", "agent integrate: tag, sessionId or task_id is required"));
    }
    Ok(())
}

/// Resolves the `agent` tool operation: prefers `action`, falls back to legacy `type` for resumed
/// sessions, and infers `"spawn"` when neither key is supplied on an unambiguous spawn payload.
pub fn resolve_agent_action(args: &JsonValue) -> Option<&str> {
    if let Some(value) = args.get("action").filter(|v| !v.is_null()) {
        return value.as_str().filter(|s| !s.is_empty());
    }
    if let Some(value) = args.get("type").filter(|v| !v.is_null()) {
        return value.as_str().filter(|s| !s.is_empty());
    }
    let has_agent = !clean(args.get("agent")).is_empty();
    let has_brief = !clean(args.get("prompt")).is_empty() || !clean(args.get("message")).is_empty() || !clean(args.get("file")).is_empty();
    (has_agent && has_brief).then_some("spawn")
}

/// Whether an `agent` call may change something: every action but the views `list`, `status` and `read`, which show the
/// jobs as they stand; an action it does not know counts as a change.
pub fn agent_call_mutates(args: &JsonValue) -> bool {
    !matches!(resolve_agent_action(args), Some("list" | "status" | "read"))
}

pub struct AgentTool {
    spec: ToolSpec,
    port: Arc<dyn AgentPort>,
    sessions: Arc<dyn SessionPort>,
    facts: Arc<dyn CallerFacts>,
}

impl AgentTool {
    /// `sessions` resolves the call's `attachments` against the caller's conversation.
    pub fn new(port: Arc<dyn AgentPort>, sessions: Arc<dyn SessionPort>, facts: Arc<dyn CallerFacts>) -> Self {
        Self { spec: spec_from_def(include_str!("defs/agent.json"), true, &[]), port, sessions, facts }
    }
}

#[async_trait]
impl Tool for AgentTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let kind = resolve_agent_action(&args).unwrap_or_default();
        if !matches!(kind, "spawn" | "send" | "list" | "close" | "cancel" | "status" | "read" | "cleanup" | "integrate") {
            return Err(super::util::invalid("action", "agent: action must be spawn, send, list, close, cancel, status, read, cleanup or integrate"));
        }
        if kind == "integrate" && ctx.surface != SurfaceKind::Lead {
            return Err(refused("lead-only", "agent: integrate is Lead-only"));
        }
        if matches!(kind, "spawn" | "send") && self.facts.is_heartbeat(&ctx.thread_id).await {
            return Err(refused("heartbeat", format!("agent: {HEARTBEAT_NO_HANDOFF}")));
        }
        if let Err((field, message)) = validate_isolation_args(kind, &args) {
            return Err(super::util::invalid(field, message));
        }
        // `attachmentParts`, `skillSelection`, and cross-session scope overrides are never the
        // model's to set: only resolved `attachments` reach the turn, skills come from its prompt,
        // and model calls stay scoped to their own session.
        let mut rest = args.clone();
        let attachments = rest.as_object_mut().and_then(|o| {
            o.insert("action".into(), Value::String(kind.to_owned()));
            o.shift_remove("type");
            o.shift_remove("attachmentParts");
            o.shift_remove("skillSelection");
            o.shift_remove("scope");
            o.shift_remove("terminal");
            o.shift_remove("term");
            o.shift_remove("allTerminals");
            o.shift_remove("attachments")
        });
        let attachment_parts = match &attachments {
            Some(_) if !matches!(kind, "spawn" | "send") => {
                return Err(super::util::invalid("attachments", "agent: attachments apply to spawn and send only"));
            }
            Some(names) => self.sessions.resolve_attachments(&ctx.thread_id, names, &ctx.cwd, "agent").await?,
            None => Vec::new(),
        };
        let runs_to_completion = kind == "integrate" || (kind == "spawn" && args.get("isolation").and_then(Value::as_str) == Some("worktree"));
        if runs_to_completion && ctx.cancel.is_cancelled() {
            return Err(cancelled());
        }
        let request = AgentRequest {
            thread: &ctx.thread_id,
            turn: Some(&ctx.turn_id),
            call: &ctx.call_id,
            parent_task_id: ctx.options.parent_task_id.as_deref(),
            args: rest,
            attachment_parts,
            cwd: &ctx.cwd,
            cancel: &ctx.cancel,
        };
        // Once copy creation, destination apply, or copy removal has begun inside `execute`,
        // cancellation takes effect only at safe phase boundaries inside the port so we never
        // drop a half-written destination or stranded worktree mid-await.
        let reply = if runs_to_completion {
            self.port.execute(request).await?
        } else {
            tokio::select! {
                biased;
                _ = ctx.cancel.cancelled() => return Err(cancelled()),
                r = self.port.execute(request) => r?,
            }
        };
        let mut answer = text(render(&reply, &clean(args.get("tag"))))?;
        answer.meta = Some(serde_json::json!({ "code": mixdog_protocol::short_note::AGENT_VIEW }));
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn worker(tag: &str, status: &str, active: bool, stamp: &str) -> WorkerRow {
        WorkerRow { tag: tag.into(), status: Some(status.into()), active, stamp: stamp.into(), ..WorkerRow::default() }
    }

    #[test]
    fn roster_lists_active_in_full_and_inactive_as_a_tail() {
        let mut busy = worker("alpha", "running", true, "2");
        busy.stage = Some("tool_running".into());
        busy.last_progress = Some("reading   files".into());
        let workers = vec![busy, worker("beta", "idle", false, "1"), worker("gamma", "closed", false, "3")];
        let jobs = vec![
            JobRow { task_id: "t1".into(), kind: "spawn".into(), status: "running".into(), tag: Some("alpha".into()), ..JobRow::default() },
            JobRow {
                task_id: "t2".into(),
                kind: "spawn".into(),
                status: "failed".into(),
                error: Some("bad\nthing".into()),
                finished: true,
                ..JobRow::default()
            },
        ];
        assert_eq!(
            render_roster(&workers, &jobs, ""),
            "agents: 3 · tasks: 2\n- alpha  running/tool_running  reading files\n- t1  spawn  running  alpha\n- idle/closed agents: 2 (latest 2; pass tag=<text> to find one)\n- gamma  closed\n- beta  idle\n- finished tasks: 1 (latest 1; pass tag=<text> to find one)\n- t2  spawn  failed  - error=bad thing"
        );
        assert_eq!(render_roster(&[], &[], ""), "agents: 0 · tasks: 0\n(no agents or tasks)");
        assert!(render_roster(&workers, &jobs, "bet").contains("(1 match tag \"bet\", showing 1)"));
    }

    /// An idle agent that left a command running is listed in full with it, however many newer idle ones there are; its card names
    /// the command too, a start's answer never.
    #[test]
    fn an_idle_agent_is_shown_with_the_commands_it_left_running() {
        let command = "task-1 running 1h, no output for 58m: poll".to_owned();
        let mut workers: Vec<WorkerRow> = (0..6).map(|at| worker(&format!("w{at}"), "idle", false, &format!("{}", at + 10))).collect();
        workers.push(WorkerRow { commands: vec![command.clone()], ..worker("left", "idle", false, "1") });
        let roster = render_roster(&workers, &[], "");
        assert!(
            roster
                .starts_with("agents: 7 · tasks: 0\n- left  idle\n  - command task-1 running 1h, no output for 58m: poll\n- idle/closed agents: 6 (latest 5;"),
            "{roster}"
        );
        let view =
            TaskView { task_id: "t9".into(), kind: Some("spawn".into()), status: Some("completed".into()), commands: vec![command], ..TaskView::default() };
        assert!(render_task(&view, true).contains("\nnotification: command task-1 running 1h, no output for 58m: poll"));
        assert!(!render_task(&TaskView { status: Some("running".into()), ..view }, false).contains("command task-1"));
    }

    #[test]
    fn start_ack_is_minimal_and_result_is_unwrapped() {
        let ack = TaskView {
            task_id: "t9".into(),
            status: Some("running".into()),
            kind: Some("spawn".into()),
            tag: Some("w".into()),
            session_id: Some("s1".into()),
            agent: Some("coder".into()),
            ..TaskView::default()
        };
        assert_eq!(render_task(&ack, false), "agent task: t9\nstatus: running\ntype: spawn\ntarget: w s1\nnotification: on completion");
        assert!(render_task(&ack, true).contains("agent: coder"));
        let done = TaskView {
            task_id: "t9".into(),
            status: Some("completed".into()),
            result: Some(TaskResult::Content("<final-answer id=1>\n done \n</final-answer>".into())),
            ..TaskView::default()
        };
        assert_eq!(render_task(&done, false), "agent task: t9\nstatus: completed\n\ndone");
    }

    /// A finished task read by `task_id` carries its result as an object: the report is its
    /// `content`, never the object; without content the object prints as JSON.
    #[test]
    fn finished_task_object_result_prints_its_content() {
        let finished = |result| TaskView { task_id: "t9".into(), status: Some("completed".into()), result: Some(result), ..TaskView::default() };
        let report = json!({ "agent": "worker", "tag": "w", "content": "<final-answer id=1>\n done \n</final-answer>" });
        for diagnostics in [false, true] {
            let text = render_task(&finished(TaskResult::Json(report.clone())), diagnostics);
            assert!(text.ends_with("\n\ndone"), "{text}");
            assert!(!text.contains("\"agent\""), "{text}");
        }
        assert_eq!(
            render_task(&finished(TaskResult::Json(json!({ "agent": "worker" }))), false),
            "agent task: t9\nstatus: completed\n\n{\n  \"agent\": \"worker\"\n}"
        );
        assert_eq!(render_task(&finished(TaskResult::Content(String::new())), false), "agent task: t9\nstatus: completed\n\n\"\"");
        // An empty authored report is not a report: the object prints, as `renderTask` does.
        assert_eq!(render_task(&finished(TaskResult::Json(json!({ "content": "" }))), false), "agent task: t9\nstatus: completed\n\n{\n  \"content\": \"\"\n}");
    }

    #[test]
    fn other_envelopes_render_as_before() {
        assert_eq!(
            render_queued(&QueuedView { tag: Some("w".into()), session_id: Some("s".into()), ..QueuedView::default() }),
            "agent message queued\ntarget: w s\nqueueDepth: 1"
        );
        assert_eq!(
            render_queued(&QueuedView { tag: Some("w".into()), session_id: Some("s".into()), notifies: true, ..QueuedView::default() }),
            "agent message queued\ntarget: w s\nqueueDepth: 1\nnotification: on completion"
        );
        assert_eq!(
            render_closed(&ClosedView { closed: true, tag: Some("w".into()), forgotten: true, ..ClosedView::default() }),
            "agent close: ok\ntag: w\nforgotten: true"
        );
        // `renderClosed` (render.mjs): the reason, the note and each session left listed follow.
        assert_eq!(
            render_closed(&ClosedView {
                session_id: Some("s1".into()),
                reason: Some("the session close was not recorded".into()),
                note: Some("n".into()),
                hide_failed: vec![HideFailed { session_id: "s2".into(), reason: "could not save".into() }],
                ..ClosedView::default()
            }),
            "agent close: not closed\nsessionId: s1\nreason: the session close was not recorded\nnote: n\nnot hidden: s2 (could not save)"
        );
        let content =
            ContentView { tag: Some("w".into()), provider: Some("p".into()), model: Some("m".into()), content: "hi".into(), ..ContentView::default() };
        assert_eq!(render_content(&content), "agent result tag=w p/m\nhi");
        assert_eq!(render(&AgentReply::Json(json!({"a":1})), ""), "{\n  \"a\": 1\n}");
        assert_eq!(compact_iso("2026-11-06T01:38:16.222Z"), "2026-11-06 01:38:16Z");
    }

    #[test]
    fn a_roster_renders_its_workers_and_jobs_or_says_there_are_none() {
        let mut busy = worker("alpha", "running", true, "");
        busy.stage = Some("tool_running".into());
        busy.last_progress = Some("reading   files".into());
        let workers = vec![busy, worker("beta", "idle", false, "1"), worker("gamma", "closed", false, "3")];
        let jobs = vec![
            JobRow { task_id: "t1".into(), kind: "spawn".into(), status: "running".into(), tag: Some("alpha".into()), ..JobRow::default() },
            JobRow {
                task_id: "t2".into(),
                kind: "spawn".into(),
                status: "failed".into(),
                error: Some("bad\nthing".into()),
                finished: true,
                ..JobRow::default()
            },
        ];
        assert_eq!(
            render(&AgentReply::Roster { workers, jobs }, ""),
            "agents: 3 · tasks: 2\n- alpha  running/tool_running  reading files\n- t1  spawn  running  alpha\n- idle/closed agents: 2 (latest 2; pass tag=<text> to find one)\n- gamma  closed\n- beta  idle\n- finished tasks: 1 (latest 1; pass tag=<text> to find one)\n- t2  spawn  failed  - error=bad thing"
        );
        assert_eq!(render(&AgentReply::Roster { workers: vec![], jobs: vec![] }, ""), "agents: 0 · tasks: 0\n(no agents or tasks)");
    }

    #[test]
    fn a_started_task_renders_its_target_and_shows_the_agent_only_with_diagnostics() {
        let ack = TaskView {
            task_id: "t9".into(),
            status: Some("running".into()),
            kind: Some("spawn".into()),
            tag: Some("w".into()),
            session_id: Some("s1".into()),
            agent: Some("coder".into()),
            ..TaskView::default()
        };
        assert_eq!(
            render(&AgentReply::Task { view: ack.clone(), diagnostics: false }, ""),
            "agent task: t9\nstatus: running\ntype: spawn\ntarget: w s1\nnotification: on completion"
        );
        assert_eq!(
            render(&AgentReply::Task { view: ack, diagnostics: true }, ""),
            "agent task: t9\nstatus: running\ntype: spawn\ntarget: w s1\nagent: coder\nnotification: on completion"
        );
    }

    #[test]
    fn a_finished_task_renders_its_final_answer() {
        let done = TaskView {
            task_id: "t9".into(),
            status: Some("completed".into()),
            result: Some(TaskResult::Content("<final-answer id=1>\n done \n</final-answer>".into())),
            ..TaskView::default()
        };
        assert_eq!(render(&AgentReply::Task { view: done, diagnostics: false }, ""), "agent task: t9\nstatus: completed\n\ndone");
    }

    #[test]
    fn a_queued_message_renders_its_target_and_depth() {
        let queued = QueuedView { tag: Some("w".into()), session_id: Some("s".into()), ..QueuedView::default() };
        assert_eq!(render(&AgentReply::Queued(queued), ""), "agent message queued\ntarget: w s\nqueueDepth: 1");
    }

    #[test]
    fn a_close_renders_its_tag_task_and_forgotten_flag() {
        let closed = ClosedView { closed: true, tag: Some("w".into()), task_id: Some("t1".into()), forgotten: true, ..ClosedView::default() };
        assert_eq!(render(&AgentReply::Closed(closed), ""), "agent close: ok\ntag: w\ntask_id: t1\nforgotten: true");
    }

    #[test]
    fn a_content_reply_renders_its_provider_model_and_text() {
        let content =
            ContentView { tag: Some("w".into()), provider: Some("p".into()), model: Some("m".into()), content: "hi".into(), ..ContentView::default() };
        assert_eq!(render(&AgentReply::Content(content), ""), "agent result tag=w p/m\nhi");
    }

    #[test]
    fn reused_queued_spawn_prints_follow_up_note() {
        let queued = QueuedView { reused: true, tag: Some("w".into()), session_id: Some("s".into()), queue_depth: Some(2), ..QueuedView::default() };
        let out = render_queued(&queued);
        assert!(out.contains("reused: true"), "{out}");
        assert!(out.contains("reused open session"), "{out}");
        assert!(out.contains("close first for a fresh session"), "{out}");
    }

    #[test]
    fn roster_omits_unknown_and_redundant_stage_progress() {
        let mut w_unknown = worker("a", "idle", false, "1000");
        w_unknown.last_progress = Some("unknown".into());
        let mut w_echo = worker("b", "running", true, "2000");
        w_echo.stage = Some("tool_running".into());
        w_echo.last_progress = Some("tool_running".into());
        let out = render_roster(&[w_unknown, w_echo], &[], "");
        assert!(!out.contains("unknown"), "{out}");
        assert!(out.contains("- b  running/tool_running\n"), "{out}");
        assert!(out.contains("- a  idle"), "{out}");
    }

    #[test]
    fn roster_sorts_mixed_epoch_ms_and_iso_stamps_chronologically() {
        let workers = vec![
            worker("older-iso", "idle", false, "2026-11-01T00:00:00.000Z"),
            worker("newer-ms", "idle", false, "1794000000000"),
            worker("newest-iso", "idle", false, "2026-11-10T00:00:00.000Z"),
        ];
        let out = render_roster(&workers, &[], "");
        let pos = |name: &str| out.find(name).unwrap_or_else(|| panic!("missing {name} in {out}"));
        assert!(pos("newest-iso") < pos("newer-ms") && pos("newer-ms") < pos("older-iso"), "{out}");
    }

    #[test]
    fn status_card_reconciles_active_stage_and_omits_redundant_or_unknown_lines() {
        let view = TaskView {
            task_id: "t1".into(),
            status: Some("running".into()),
            kind: Some("send".into()),
            tag: Some("w".into()),
            session_id: Some("s1".into()),
            worker_status: Some("idle".into()),
            stage: Some("idle".into()),
            worker_stage: Some("tool_running".into()),
            last_progress: Some("tool running".into()),
            diagnostic: Some("tool running".into()),
            ..TaskView::default()
        };
        let out = render_task(&view, true);
        assert!(out.contains("worker: running/tool_running"), "{out}");
        assert!(!out.contains("worker: idle/"), "{out}");
        assert!(!out.contains("worker_stage:"), "{out}");
        assert!(!out.contains("last_progress:"), "{out}");
        assert!(!out.contains("diagnostic:"), "{out}");

        let unknown_view = TaskView {
            task_id: "t2".into(),
            status: Some("running".into()),
            worker_status: Some("idle".into()),
            stage: Some("unknown".into()),
            worker_stage: Some("opening".into()),
            last_progress: Some("unknown".into()),
            diagnostic: Some("unknown".into()),
            ..TaskView::default()
        };
        let out = render_task(&unknown_view, true);
        assert!(out.contains("worker: running/opening"), "{out}");
        assert!(!out.contains("unknown"), "{out}");
    }

    #[test]
    fn agent_schema_documents_cancel_closes_and_exposes_model_args() {
        let def: Value = serde_json::from_str(include_str!("defs/agent.json")).expect("valid agent.json");
        let props = def["inputSchema"]["properties"].as_object().unwrap();
        let actions = props["action"]["enum"].as_array().expect("action enum");
        assert!(!props.contains_key("type"), "legacy type should not remain in agent.json properties");
        assert_eq!(def["inputSchema"]["required"], json!(["action"]));
        assert!(actions.iter().any(|v| v == "spawn") && actions.iter().any(|v| v == "cancel"));
        for key in ["sessionId", "force", "recover", "isolation"] {
            assert!(props.contains_key(key), "missing {key} in agent.json");
        }
        assert!(actions.iter().any(|v| v == "integrate"), "missing integrate in agent.json action enum");
        for forbidden in ["scope", "terminal", "term", "allTerminals"] {
            assert!(!props.contains_key(forbidden), "{forbidden} should not be in agent.json");
        }
        assert_eq!(def["inputSchema"]["additionalProperties"], Value::Bool(false));
    }

    #[test]
    fn render_integrated_reports_apply_state_and_paths() {
        let ok = IntegrateView {
            worker_id: "iso_1".into(),
            tag: Some("w1".into()),
            session_id: Some("s1".into()),
            copy_removed: true,
            touched_paths: vec!["src/a.rs".into(), "src/b.rs".into()],
            note: None,
        };
        let rendered = render(&AgentReply::Integrated(ok), "");
        assert!(rendered.contains("applied unstaged (copy removed)"), "{rendered}");
        assert!(rendered.contains("tag: w1"), "{rendered}");
        assert!(rendered.contains("touchedPaths (2): src/a.rs, src/b.rs"), "{rendered}");

        let kept = IntegrateView {
            worker_id: "iso_1b".into(),
            tag: Some("w1".into()),
            session_id: Some("s1".into()),
            copy_removed: false,
            touched_paths: vec!["src/a.rs".into()],
            note: Some("kept copy: unrepresented work remains (ignored: .env.local)".into()),
        };
        let rendered_kept = render(&AgentReply::Integrated(kept), "");
        assert!(rendered_kept.contains("applied unstaged (copy kept)"), "{rendered_kept}");
        assert!(rendered_kept.contains("unrepresented work remains"), "{rendered_kept}");

        let noop =
            IntegrateView { worker_id: "iso_2".into(), tag: Some("w2".into()), session_id: None, copy_removed: true, touched_paths: Vec::new(), note: None };
        let rendered_noop = render(&AgentReply::Integrated(noop), "");
        assert!(rendered_noop.contains("no changes (copy removed)"), "{rendered_noop}");
        assert!(rendered_noop.contains("touchedPaths: (none)"), "{rendered_noop}");
    }

    #[test]
    fn response_activity_renders_phase_duration_and_optional_frame_with_diagnostics() {
        let base = |activity: Option<ResponseActivityView>| TaskView {
            task_id: "t1".into(),
            status: Some("running".into()),
            kind: Some("spawn".into()),
            tag: Some("scout".into()),
            session_id: Some("sess_1".into()),
            worker_status: Some("running".into()),
            stage: Some("streaming".into()),
            last_progress: Some("awaiting response".into()),
            silent_for_secs: Some(14),
            diagnostic: Some("existing diagnostic".into()),
            response_activity: activity,
            started_at: Some("2026-03-01T10:00:00.000Z".into()),
            elapsed: Some("14s (running)".into()),
            ..TaskView::default()
        };

        let waiting =
            render_task(&base(Some(ResponseActivityView { phase: "waiting".into(), duration: Some("14s".into()), last_stream_activity_at: None })), true);
        assert!(
            waiting.contains("\nlast_progress: awaiting response\nresponse_phase: waiting (14s)\nsilent_for: 14s\ndiagnostic: existing diagnostic\n"),
            "{waiting}"
        );
        assert!(!waiting.contains("last_provider_frame:"), "{waiting}");

        let thinking = base(Some(ResponseActivityView {
            phase: "thinking".into(),
            duration: Some("3m12s".into()),
            last_stream_activity_at: Some("2026-03-01T10:00:12.345Z".into()),
        }));
        let rendered_thinking = render_task(&thinking, true);
        assert!(rendered_thinking.contains("\nresponse_phase: thinking (3m12s)\nlast_provider_frame: 2026-03-01 10:00:12Z\n"), "{rendered_thinking}");
        assert!(!rendered_thinking.contains("response_phase: waiting"), "{rendered_thinking}");

        let ack = render_task(&thinking, false);
        assert!(!ack.contains("response_phase:") && !ack.contains("last_provider_frame:"), "{ack}");

        let streaming =
            render_task(&base(Some(ResponseActivityView { phase: "streaming".into(), duration: Some("5s".into()), last_stream_activity_at: None })), true);
        assert!(streaming.contains("\nresponse_phase: streaming (5s)\n"), "{streaming}");

        let quiet = render_task(
            &base(Some(ResponseActivityView {
                phase: "quiet".into(),
                duration: Some("45s".into()),
                last_stream_activity_at: Some("2026-03-01T10:00:12.000Z".into()),
            })),
            true,
        );
        assert!(quiet.contains("\nresponse_phase: quiet (45s)\nlast_provider_frame: 2026-03-01 10:00:12Z\n"), "{quiet}");

        let no_duration = render_task(&base(Some(ResponseActivityView { phase: "waiting".into(), duration: None, last_stream_activity_at: None })), true);
        assert!(no_duration.contains("\nresponse_phase: waiting\n"), "{no_duration}");

        let blank = render_task(
            &base(Some(ResponseActivityView {
                phase: "  ".into(),
                duration: Some("5s".into()),
                last_stream_activity_at: Some("2026-03-01T10:00:12.000Z".into()),
            })),
            true,
        );
        assert!(!blank.contains("response_phase:") && !blank.contains("last_provider_frame:"), "{blank}");
    }
}
