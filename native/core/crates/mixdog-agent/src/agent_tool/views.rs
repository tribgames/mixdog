//! The job and worker views: the roster's worker and job rows
//! and the single-job status card, read from the job board, the tag registry and the
//! worker sessions. Nothing here writes: a finished job is frozen history, and a live one
//! reports the worker's progress as [`progress`](super::progress) derives it.

use std::sync::Arc;
use std::sync::LazyLock;

use async_trait::async_trait;
use mixdog_js::JsRegex;
use mixdog_js::js_trim;
use mixdog_tools::orch::agent::JobRow;
use mixdog_tools::orch::agent::ResponseActivityView;
use mixdog_tools::orch::agent::TaskResult;
use mixdog_tools::orch::agent::TaskView;
use mixdog_tools::orch::agent::WorkerRow;
use serde_json::Value;

use super::board::JobBoard;
use super::board::JobMeta;
use super::board::JobSnapshot;
use super::dispatch::first_truthy;
use super::flow::stages::TurnStage;
use super::host::Job;
use super::host::ListOptions;
use super::host::Registry;
use super::host::ResolveOptions;
use super::host::Views;
use super::progress::Progress;
use super::progress::ProgressInput;
use super::progress::RuntimeFacts;
use super::progress::Snapshot;
use super::progress::ToolSilence;
use super::progress::WatchdogPolicy;
use super::progress::WatchdogState;
use super::progress::frozen_progress;
use super::progress::is_active_stage;
use super::progress::progress_fields;
use super::scope::Scope;
use super::scope::clean;
use super::stamp::elapsed_from_stamps;
use super::stamp::iso_from_ms;
use crate::env::Clock;

/// A session clock as the record holds it. A session's own header carries epoch milliseconds (a
/// number); a worker-index row carries an ISO string. A number is shown as its digits, which
/// is not read as a time: no elapsed label.
#[derive(Clone, PartialEq, Debug)]
pub enum Stamp {
    Ms(i64),
    Text(String),
}

impl Stamp {
    /// `String(value)` when `value` is truthy (`0` and `''` are skipped by `||`).
    pub fn shown(&self) -> Option<String> {
        match self {
            Self::Ms(0) => None,
            Self::Ms(ms) => Some(ms.to_string()),
            Self::Text(text) if text.is_empty() => None,
            Self::Text(text) => Some(text.clone()),
        }
    }

    /// Epoch milliseconds for sorting regardless of whether the source stored a number or ISO text.
    pub fn as_ms(&self) -> Option<i64> {
        match self {
            Self::Ms(ms) if *ms > 0 => Some(*ms),
            Self::Ms(_) => None,
            Self::Text(text) => {
                let trimmed = js_trim(text);
                if trimmed.is_empty() {
                    return None;
                }
                if let Ok(ms) = trimmed.parse::<i64>() {
                    return (ms > 0).then_some(ms);
                }
                let parsed = mixdog_js::time::date_parse(trimmed);
                (parsed.is_finite() && parsed > 0.0).then_some(parsed as i64)
            }
        }
    }
}

/// What the host knows of a worker session (`mgr.getSession`).
#[derive(Clone, Default, PartialEq, Debug)]
pub struct WorkerFacts {
    pub id: String,
    pub agent: Option<String>,
    /// The tag the session itself carries.
    pub tag: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub preset: Option<String>,
    pub effort: Option<String>,
    pub fast: bool,
    pub effort_auto: Option<mixdog_ai::effort::EffortAuto>,
    /// `session.status`.
    pub status: Option<String>,
    pub closed: bool,
    /// `session.stage`.
    pub stage: Option<String>,
    pub awaiting_user: bool,
    /// The session's clocks exactly as the record holds them (see [`Stamp`]).
    pub created_at: Option<Stamp>,
    pub updated_at: Option<Stamp>,
    pub last_used_at: Option<Stamp>,
    pub client_host_pid: Option<u64>,
    /// `workerResultText`: the last assistant message, else the last handoff, else a placeholder.
    pub result_text: String,
}

/// The runtime state a progress read is a function of.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct WorkerLive {
    /// `runtime.stage`.
    pub runtime_stage: Option<String>,
    pub snapshot: Option<Snapshot>,
    pub runtime: Option<RuntimeFacts>,
    pub policy: Option<WatchdogPolicy>,
    pub watchdog_state: WatchdogState,
    pub queued_followups: Option<u64>,
    /// Set while the worker's turn waits on shell jobs.
    pub tool_silence: Option<ToolSilence>,
    /// The turn sits in `task wait` (`runtime.taskWaits > 0`).
    pub task_waiting: bool,
}

/// The worker sessions, from the session directory.
#[async_trait]
pub trait Workers: Send + Sync {
    /// Reads stored sessions too (workerResultText), so it waits on the store.
    async fn session(&self, session_id: &str) -> Option<WorkerFacts>;
    /// The session's record without its result: what a status lookup reads (`loadSessionStatus`), no transcript read.
    async fn session_status(&self, session_id: &str) -> Option<WorkerFacts> {
        self.session(session_id).await
    }
    fn live(&self, session_id: &str) -> WorkerLive;
    /// The background commands each of the sessions still has running although no turn of it runs, each its task's id and what it
    /// does ([`WorkerRow::commands`]); none of one while its turn runs, whose own they are.
    async fn left_commands(&self, session_ids: &[String]) -> Vec<Vec<String>> {
        vec![Vec::new(); session_ids.len()]
    }
    /// `agentSessionEntries`: the tag-bound sessions (and, when `scan_sessions`, stored ones)
    /// visible in `scope`, as `(tag, session)`.
    async fn entries(&self, scan_sessions: bool, scope: &Scope) -> Vec<(String, WorkerFacts)>;
}

pub struct JobViews {
    board: JobBoard,
    registry: Arc<dyn Registry>,
    workers: Arc<dyn Workers>,
    clock: Arc<dyn Clock>,
}

const ACTIVE_STAGES: [&str; 6] = ["connecting", "requesting", "streaming", "tool_running", "running", "cancelling"];

fn lowered(value: &str) -> String {
    js_trim(value).to_lowercase()
}

// Asked of every worker row on every status pass: compiled once.
static CANCELLED_STATE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^(?:cancelled|canceled|killed|cancel[-_\s]?(?:unconfirmed|pending))$", ""));
static TERMINAL_WORKER_STATUS: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r"^(idle|closed|complete|completed|done|success|fail|failed|error|cancelled|canceled|killed|timeout)$", "i"));

fn is_cancelled_state(value: &str) -> bool {
    CANCELLED_STATE.is_match(value)
}

fn is_terminal_worker_status(value: &str) -> bool {
    TERMINAL_WORKER_STATUS.is_match(js_trim(value))
}

/// `isActiveWorkerRow`: `status` decides; the stage stands in for a row with no status. A
/// cancel in either field is not work.
pub fn is_active_worker(status: &str, stage: &str) -> bool {
    let (stage, status) = (lowered(stage), lowered(status));
    if is_cancelled_state(&stage) || is_cancelled_state(&status) {
        return false;
    }
    let effective = if status.is_empty() { &stage } else { &status };
    if ACTIVE_STAGES.contains(&effective.as_str()) {
        return true;
    }
    if effective.is_empty() || effective == "unknown" {
        return false;
    }
    !is_terminal_worker_status(effective)
}

/// `isOpenIdleRow`: a finished worker that is still open: it takes follow-ups and can be closed.
pub fn is_open_idle(status: &str, stage: &str) -> bool {
    let (stage, status) = (lowered(stage), lowered(status));
    if is_cancelled_state(&stage) || is_cancelled_state(&status) {
        return false;
    }
    (if status.is_empty() { stage } else { status }) == "idle"
}

fn worker_status(facts: &WorkerFacts) -> String {
    if facts.closed { "closed".to_owned() } else { facts.status.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| "idle".to_owned()) }
}

/// `rowState`.
fn row_state(facts: &WorkerFacts, runtime_stage: Option<&str>) -> (String, String) {
    let status = worker_status(facts);
    let stage = facts.stage.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| {
        if matches!(status.as_str(), "idle" | "error" | "closed") {
            status.clone()
        } else {
            runtime_stage.filter(|s| !s.is_empty()).map(str::to_owned).unwrap_or_else(|| status.clone())
        }
    });
    (status, stage)
}

/// A job as the status card reads it: a board row, or the worker session standing in for
/// one that was pruned.
struct JobData {
    task_id: Option<String>,
    operation: String,
    status: String,
    started_at: Option<String>,
    finished_at: Option<String>,
    error: Option<String>,
    result: Option<TaskResult>,
    meta: JobMeta,
    turn_stage: Option<(TurnStage, i64)>,
    live_allowed: bool,
}

impl JobData {
    fn from_snapshot(s: JobSnapshot, live_allowed: bool) -> Self {
        Self {
            task_id: Some(s.task_id),
            operation: s.operation,
            status: s.status,
            started_at: Some(iso_from_ms(s.started_ms)),
            finished_at: s.finished_ms.map(iso_from_ms),
            error: s.error,
            result: s.result,
            meta: s.meta,
            turn_stage: s.turn_stage,
            live_allowed,
        }
    }
}

fn is_terminal_job(status: &str) -> bool {
    matches!(lowered(status).as_str(), "completed" | "failed" | "cancelled" | "canceled")
}

fn apply_turn_stage(now_ms: i64, turn_stage: Option<(TurnStage, i64)>, progress: &mut Progress) -> bool {
    let Some((stage, at)) = turn_stage else { return false };
    if stage == TurnStage::Started && progress.worker_stage != "unknown" {
        return false;
    }
    let waited = Some((now_ms - at).max(0) / 1000).filter(|secs| *secs >= 5 && stage != TurnStage::Started);
    progress.worker_stage = stage.word().to_owned();
    progress.last_progress = match waited {
        Some(secs) => format!("{} ({secs}s)", stage.describe()),
        None => stage.describe().to_owned(),
    };
    progress.diagnostic = progress.last_progress.clone();
    progress.silent_for_secs = None;
    true
}

/// Projects live response activity of an authorized, currently running agent's active turn.
pub(super) fn project_response_activity(live: &WorkerLive, effective_stage: Option<&str>, now: i64) -> Option<ResponseActivityView> {
    let stage = effective_stage
        .filter(|s| !s.is_empty())
        .or_else(|| live.runtime_stage.as_deref().filter(|s| !s.is_empty()))
        .or_else(|| live.snapshot.as_ref().and_then(|s| s.stage.as_deref()).filter(|s| !s.is_empty()));
    let stage = super::progress::displayed_stage(stage?, live.snapshot.as_ref());
    if !matches!(stage, "connecting" | "requesting" | "streaming" | "running") {
        return None;
    }
    let activity = live.snapshot.as_ref()?.response_activity?;
    let phase = js_trim(activity.phase);
    if phase.is_empty() {
        return None;
    }
    let duration = (activity.since > 0).then(|| elapsed_from_stamps(&iso_from_ms(activity.since), &iso_from_ms(now.max(activity.since)), now)).flatten();
    let last_stream_activity_at = (activity.last_stream_activity_at > 0).then(|| iso_from_ms(activity.last_stream_activity_at));
    Some(ResponseActivityView { phase: phase.to_owned(), duration, last_stream_activity_at })
}

impl JobViews {
    pub fn new(board: JobBoard, registry: Arc<dyn Registry>, workers: Arc<dyn Workers>, clock: Arc<dyn Clock>) -> Self {
        Self { board, registry, workers, clock }
    }

    /// `sessionProgressExtras`.
    async fn progress_with_live(
        &self,
        session_id: &str,
        task_status: Option<&str>,
        fallback_status: Option<&str>,
        fallback_stage: Option<&str>,
        turn_stage: Option<(TurnStage, i64)>,
    ) -> (Progress, WorkerLive, i64) {
        let now = self.clock.now_ms();
        let facts = self.workers.session_status(session_id).await;
        let live = self.workers.live(session_id);
        let build = |session_status: Option<&str>| {
            progress_fields(&ProgressInput {
                now,
                session_status,
                runtime_stage: live.runtime_stage.as_deref(),
                snapshot: live.snapshot.as_ref(),
                runtime: live.runtime.as_ref(),
                policy: live.policy,
                watchdog_state: Some(&live.watchdog_state),
                queued_followups: live.queued_followups,
                task_status,
                last_tool_call: None,
                tool_silence: live.tool_silence.as_ref(),
            })
        };
        let raw_status = facts.as_ref().and_then(|f| f.status.as_deref()).filter(|s| !s.is_empty());
        let mut progress = build(raw_status);
        if !apply_turn_stage(now, turn_stage, &mut progress)
            && progress.worker_stage == "unknown"
            && let Some(fallback) = fallback_stage.filter(|s| !s.is_empty()).or_else(|| fallback_status.filter(|s| !s.is_empty()))
        {
            progress = build(Some(fallback));
        }
        (progress, live, now)
    }

    async fn progress_of(
        &self,
        session_id: &str,
        task_status: Option<&str>,
        fallback_status: Option<&str>,
        fallback_stage: Option<&str>,
        turn_stage: Option<(TurnStage, i64)>,
    ) -> Progress {
        self.progress_with_live(session_id, task_status, fallback_status, fallback_stage, turn_stage).await.0
    }

    async fn apply_job_progress(&self, view: &mut TaskView, job: &JobData) {
        let apply = |view: &mut TaskView, p: Progress| {
            view.worker_stage = Some(p.worker_stage);
            view.last_progress = Some(p.last_progress);
            view.diagnostic = Some(p.diagnostic);
            view.silent_for_secs = p.silent_for_secs;
            view.watchdog = p.watchdog;
            view.tool_silent_for = p.tool_silent_for;
            view.queued_followups = p.queued_followups;
        };
        if is_terminal_job(&job.status) {
            // Frozen history: tags are reused, so the session may now run a different job.
            let frozen = frozen_progress(&job.status);
            view.worker_status = Some(frozen.worker_stage.clone());
            view.stage = Some(frozen.worker_stage.clone());
            apply(view, frozen);
        } else if let Some(session_id) = job.meta.session_id.as_deref().filter(|s| !s.is_empty()) {
            let mut closed = false;
            if let Some(facts) = self.workers.session(session_id).await {
                closed = facts.closed;
                if let Some(provider) = facts.provider.as_deref().filter(|p| !p.is_empty())
                    && let Some(model) = facts.model.as_deref().filter(|m| !m.is_empty())
                {
                    view.provider = Some(provider.to_owned());
                    view.model = Some(model.to_owned());
                    view.effort = facts.effort.as_deref().filter(|e| !e.is_empty()).map(str::to_owned);
                    view.fast = Some(facts.fast);
                }
                view.worker_status = Some(worker_status(&facts));
                view.stage = Some(self.progress_of(session_id, None, None, None, None).await.worker_stage);
            }
            let (mut live, snapshot_live, now) = self.progress_with_live(session_id, Some(&job.status), None, None, None).await;
            // Until the session started the job's turn, what it reports is of an earlier turn: the card names the stage
            // the job's own turn waits in. Once started, the stage stands in only where the session reports none.
            if apply_turn_stage(now, job.turn_stage, &mut live) {
                view.stage = Some(live.worker_stage.clone());
            }
            if !closed && is_active_stage(&live.worker_stage) {
                view.worker_status = Some("running".to_owned());
                if view.stage.as_deref().is_none_or(|s| s == "unknown" || !is_active_stage(s)) {
                    view.stage = Some(live.worker_stage.clone());
                }
            } else if view.stage.as_deref() == Some("unknown") && live.worker_stage != "unknown" {
                view.stage = Some(live.worker_stage.clone());
            }
            if job.live_allowed && !closed && lowered(&job.status) == "running" {
                view.response_activity = project_response_activity(&snapshot_live, Some(&live.worker_stage), now);
            }
            apply(view, live);
        } else {
            let spawning = job.status == "running";
            let status = if job.status.is_empty() { "unknown".to_owned() } else { job.status.clone() };
            apply(
                view,
                Progress {
                    worker_stage: if spawning { "spawning".to_owned() } else { status.clone() },
                    last_progress: if spawning { "spawning worker session".to_owned() } else { status.clone() },
                    diagnostic: if spawning { "worker session not started yet".to_owned() } else { status },
                    ..Progress::default()
                },
            );
        }
    }

    /// The job as a status card.
    async fn render(&self, job: JobData, include_result: bool) -> Job {
        let now = self.clock.now_ms();
        let meta = &job.meta;
        let mut view = TaskView {
            task_id: job.task_id.clone().unwrap_or_default(),
            status: Some(job.status.clone()),
            kind: Some(job.operation.clone()),
            tag: meta.tag.clone().filter(|t| !t.is_empty()),
            session_id: meta.session_id.clone().filter(|t| !t.is_empty()),
            agent: meta.agent.clone().filter(|t| !t.is_empty()),
            provider: meta.provider.clone().filter(|t| !t.is_empty()),
            model: meta.model.clone().filter(|t| !t.is_empty()),
            effort: meta.effort.clone().filter(|t| !t.is_empty()),
            fast: meta.fast,
            started_at: job.started_at.clone(),
            finished_at: job.finished_at.clone(),
            error: job.error.clone().filter(|t| !t.is_empty()),
            ..TaskView::default()
        };
        if meta.respawned {
            view.respawned = true;
            view.note = Some("previous session reaped — fresh session, no prior context; re-supply anchors if needed".to_owned());
        } else if meta.resumed {
            view.resumed = true;
            view.note = Some("previous session reaped — resumed from its saved transcript, prior context kept".to_owned());
        } else if meta.reused {
            view.reused = true;
            view.note = Some("reused open session — brief delivered as a follow-up, prior context kept; close first for a fresh session".to_owned());
        }
        self.apply_job_progress(&mut view, &job).await;
        if let Some(session_id) = view.session_id.as_deref() {
            view.commands = self.workers.left_commands(&[session_id.to_owned()]).await.pop().unwrap_or_default();
        }
        view.elapsed = elapsed_from_stamps(job.started_at.as_deref().unwrap_or_default(), job.finished_at.as_deref().unwrap_or_default(), now);
        if include_result {
            view.result = job.result.clone();
        }
        Job { task_id: job.task_id, session_id: meta.session_id.clone().filter(|s| !s.is_empty()), view }
    }

    /// The job `task_id` as its status card (the answer to a spawn or send).
    pub async fn card(&self, task_id: &str, scope: &Scope, include_result: bool) -> Option<Job> {
        let (snapshot, owned) = self.board.get_scoped(task_id, scope)?;
        Some(self.render(JobData::from_snapshot(snapshot, owned), include_result).await)
    }

    /// `getJob`.
    fn find(&self, args: &Value, scope: &Scope) -> Result<(JobSnapshot, bool), String> {
        let task_id = clean(args.get("task_id"));
        if !task_id.is_empty() {
            return self.board.get_scoped(&task_id, scope).ok_or_else(|| format!("agent read/status: task \"{task_id}\" not found"));
        }
        let target = first_truthy(&[args.get("tag"), args.get("sessionId")]);
        if target.is_empty() {
            return Err("agent read/status: task_id, tag, or sessionId is required".to_owned());
        }
        let mut candidates: Vec<(JobSnapshot, bool)> = self
            .board
            .list_jobs_scoped(scope)
            .into_iter()
            .filter(|(t, _)| t.meta.tag.as_deref() == Some(target.as_str()) || t.meta.session_id.as_deref() == Some(target.as_str()))
            .collect();
        if candidates.is_empty() {
            return Err(format!("agent read/status: no task found for tag/sessionId \"{target}\""));
        }
        // The newest when several match one tag.
        candidates.sort_by_key(|(candidate, _)| std::cmp::Reverse(candidate.started_ms));
        Ok(candidates.swap_remove(0))
    }

    /// `workerFallbackJob`: a worker session outlives its spawn task, which is pruned or lost
    /// with a restart.
    async fn worker_fallback(&self, target: &str, scope: &Scope) -> Result<Option<JobData>, String> {
        // "No such worker" is an answer only from the worker rows read whole.
        self.registry.refresh_tags_from_sessions(true, scope).await?;
        let opts = ResolveOptions { scan_sessions: true, exclude_terminal_traces: false, skip_released: false };
        let Some(session_id) = self.registry.resolve_tag_before_id(target, scope, opts).await? else { return Ok(None) };
        let Some(session) = self.workers.session(&session_id).await else { return Ok(None) };
        let status = worker_status(&session);
        Ok(Some(JobData {
            task_id: None,
            operation: "worker".to_owned(),
            status,
            // session.createdAt || null: the number itself, which the card shows as its digits.
            started_at: session.created_at.as_ref().and_then(Stamp::shown),
            finished_at: None,
            error: None,
            result: Some(TaskResult::Content(session.result_text.clone())),
            meta: JobMeta {
                tag: if session_id != target { Some(target.to_owned()) } else { session.tag.clone() },
                session_id: Some(session_id),
                agent: session.agent.clone(),
                preset: session.preset.clone(),
                provider: session.provider.clone(),
                model: session.model.clone(),
                effort: session.effort.clone(),
                fast: Some(session.fast),
                ..JobMeta::default()
            },
            turn_stage: None,
            live_allowed: true,
        }))
    }
}

#[async_trait]
impl Views for JobViews {
    async fn get_job_or_worker(&self, args: &Value, scope: &Scope, include_result: bool) -> Result<Job, String> {
        let error = match self.find(args, scope) {
            Ok((snapshot, owned)) => return Ok(self.render(JobData::from_snapshot(snapshot, owned), include_result).await),
            Err(error) => error,
        };
        let target = first_truthy(&[args.get("tag"), args.get("sessionId")]);
        if !target.is_empty()
            && let Some(job) = self.worker_fallback(&target, scope).await?
        {
            return Ok(self.render(job, include_result).await);
        }
        Err(error)
    }

    async fn list(&self, scope: &Scope, options: ListOptions) -> Result<Vec<WorkerRow>, String> {
        self.registry.refresh_tags_from_sessions(options.scan_sessions, scope).await?;
        let mut running_stages: std::collections::HashMap<String, (TurnStage, i64)> = std::collections::HashMap::new();
        for job in self.board.list_jobs(scope) {
            if !job.is_terminal()
                && let Some(session_id) = job.meta.session_id.filter(|s| !s.is_empty())
                && let Some(stage) = job.turn_stage
            {
                running_stages.insert(session_id, stage);
            }
        }
        let (mut rows, mut sessions) = (Vec::new(), Vec::new());
        for (tag, facts) in self.workers.entries(options.scan_sessions, scope).await {
            // An agent its owner closed (and no turn started on since) is not listed, as Node's list drops it once closed.
            if self.registry.is_released(&facts.id) {
                continue;
            }
            let live = self.workers.live(&facts.id);
            let (status, stage) = row_state(&facts, live.runtime_stage.as_deref());
            // Whether a row is listed depends on its status and stage alone, so a finished
            // worker is dropped before its progress is read.
            let listed = options.include_terminal
                || is_active_worker(&status, &stage)
                || (options.include_idle && is_open_idle(&status, &stage))
                || (options.include_closed && status == "closed");
            if !listed {
                continue;
            }
            let turn_stage = running_stages.get(&facts.id).copied();
            let progress = self.progress_of(&facts.id, None, Some(&status), Some(&stage), turn_stage).await;
            let hung = progress.diagnostic.starts_with("tool possibly hung").then(|| progress.diagnostic.clone());
            let stamp = facts
                .updated_at
                .as_ref()
                .and_then(Stamp::as_ms)
                .or_else(|| facts.last_used_at.as_ref().and_then(Stamp::as_ms))
                .map(|ms| ms.to_string())
                .or_else(|| facts.updated_at.as_ref().and_then(Stamp::shown))
                .or_else(|| facts.last_used_at.as_ref().and_then(Stamp::shown))
                .unwrap_or_default();
            sessions.push(facts.id);
            rows.push(WorkerRow {
                tag,
                active: facts.awaiting_user || is_active_worker(&status, &stage),
                status: Some(status),
                stage: Some(stage),
                last_progress: Some(progress.last_progress),
                tool_silent_for: progress.tool_silent_for,
                hung_diagnostic: hung,
                stamp,
                commands: Vec::new(),
            });
        }
        let commands = self.workers.left_commands(&sessions).await;
        for (row, commands) in rows.iter_mut().zip(commands) {
            row.commands = commands;
        }
        Ok(rows)
    }

    async fn list_jobs(&self, scope: &Scope) -> Vec<JobRow> {
        let mut rows = Vec::new();
        for task in self.board.list_jobs(scope) {
            // A running job whose worker belongs to another host process is not this one's.
            if let Some(wanted) = scope.host_pid
                && !task.is_terminal()
            {
                let pid = match task.meta.session_id.as_deref() {
                    Some(id) => self.workers.session(id).await.and_then(|s| s.client_host_pid).filter(|p| *p > 0),
                    None => None,
                };
                if pid.is_some_and(|pid| pid != wanted) {
                    continue;
                }
            }
            let finished = task.is_terminal();
            rows.push(JobRow {
                stamp: task.finished_ms.unwrap_or(task.started_ms).to_string(),
                task_id: task.task_id,
                kind: task.operation,
                status: task.status,
                tag: task.meta.tag,
                error: task.error,
                finished,
            });
        }
        rows
    }
}

#[cfg(test)]
mod route_sync_tests {
    use super::*;
    use crate::agent_tool::board::{Completion, JobOwner, NewJob};
    use crate::agent_tool::host::{Released, Resumable, TurnMark};
    use crate::agent_tool::progress::ResponseActivity;
    use crate::agent_tool::scope::{SessionFacts, TagRecord};
    use mixdog_protocol::ThreadId;
    use mixdog_tools::exec::AgentTasks;
    use mixdog_tools::orch::agent::render_task;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const NOW: i64 = 1_700_000_000_000;

    struct FixedClock;
    impl Clock for FixedClock {
        fn now_ms(&self) -> i64 {
            NOW
        }
    }

    #[derive(Default)]
    struct StubRegistry(Vec<(&'static str, &'static str, &'static str)>);
    #[async_trait]
    impl Registry for StubRegistry {
        async fn resolve_tombstone_owners(&self) {}
        async fn refresh_tags_from_sessions(&self, _: bool, _: &Scope) -> Result<(), String> {
            Ok(())
        }
        async fn resolve_tag(&self, target: &str, scope: &Scope, _: ResolveOptions) -> Result<Option<String>, String> {
            Ok(self.0.iter().find_map(|&(tag, sid, owner)| {
                let hit = if target.starts_with("sess_") { sid == target } else { tag == target };
                (hit && scope.caller_session_id.as_deref().is_none_or(|c| c == owner)).then(|| sid.to_owned())
            }))
        }
        async fn resolve_tag_before_id(&self, target: &str, scope: &Scope, opts: ResolveOptions) -> Result<Option<String>, String> {
            if let Some(sid) = self
                .0
                .iter()
                .find_map(|&(tag, sid, owner)| (tag == target && scope.caller_session_id.as_deref().is_none_or(|c| c == owner)).then(|| sid.to_owned()))
            {
                return Ok(Some(sid));
            }
            if target.starts_with("sess_") {
                return self.resolve_tag(target, scope, opts).await;
            }
            Ok(None)
        }
        async fn live_session(&self, _: &str) -> Option<SessionFacts> {
            None
        }
        fn tag_session(&self, _: &str) -> Option<String> {
            None
        }
        fn has_tag_agent(&self, _: &str) -> bool {
            false
        }
        async fn tag_for_session(&self, _: &str) -> Option<String> {
            None
        }
        fn unbind_tag(&self, _: &str) {}
        async fn bind_tag(&self, _: &str, _: &SessionFacts, _: &str) {}
        fn forget_terminal_session(&self, _: Option<&str>, _: &str) {}
        fn remove_worker_row(&self, _: &str) {}
        fn release_closed_at(&self, _: &Scope, _: Option<&str>, _: &str, _: &[String], _: Option<&HashMap<String, Option<TurnMark>>>) -> Released {
            Released::default()
        }
        fn mark_released(&self, _: &[String]) {}
        fn read_worker_rows(&self, _: &Scope) -> Result<Vec<TagRecord>, String> {
            Ok(Vec::new())
        }
        fn bound_sessions(&self) -> Vec<String> {
            Vec::new()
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

    struct StubWorkers {
        facts: Mutex<WorkerFacts>,
        live: Mutex<WorkerLive>,
        calls: AtomicUsize,
    }
    impl StubWorkers {
        fn new(facts: WorkerFacts) -> Self {
            Self { facts: Mutex::new(facts), live: Mutex::new(WorkerLive::default()), calls: AtomicUsize::new(0) }
        }
    }
    #[async_trait]
    impl Workers for StubWorkers {
        async fn session(&self, _: &str) -> Option<WorkerFacts> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Some(self.facts.lock().unwrap().clone())
        }
        fn live(&self, _: &str) -> WorkerLive {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.live.lock().unwrap().clone()
        }
        async fn entries(&self, _: bool, _: &Scope) -> Vec<(String, WorkerFacts)> {
            Vec::new()
        }
    }

    #[tokio::test]
    async fn live_job_card_surfaces_committed_active_route_from_worker_session() {
        let clock: Arc<dyn Clock> = Arc::new(FixedClock);
        let board = JobBoard::new(clock.clone(), None, None);
        let task_id = board
            .register(NewJob {
                operation: "spawn".into(),
                meta: JobMeta {
                    tag: Some("scout".into()),
                    session_id: Some("sess_w1".into()),
                    agent: Some("worker".into()),
                    provider: Some("openai".into()),
                    model: Some("gpt-5".into()),
                    effort: Some("high".into()),
                    fast: Some(false),
                    ..JobMeta::default()
                },
                ..NewJob::default()
            })
            .unwrap();
        let workers = Arc::new(StubWorkers::new(WorkerFacts {
            id: "sess_w1".into(),
            provider: Some("anthropic".into()),
            model: Some("sonnet-4".into()),
            effort: Some("low".into()),
            fast: true,
            status: Some("running".into()),
            ..WorkerFacts::default()
        }));
        let views = JobViews::new(board, Arc::new(StubRegistry::default()), workers, clock);
        let card = views.card(&task_id, &Scope::default(), false).await.expect("card");
        assert_eq!(
            (card.view.provider.as_deref(), card.view.model.as_deref(), card.view.effort.as_deref(), card.view.fast),
            (Some("anthropic"), Some("sonnet-4"), Some("low"), Some(true))
        );
    }

    #[tokio::test]
    async fn live_job_card_clears_effort_and_flips_fast_even_on_same_provider_and_model() {
        let clock: Arc<dyn Clock> = Arc::new(FixedClock);
        let board = JobBoard::new(clock.clone(), None, None);
        let task_id = board
            .register(NewJob {
                operation: "spawn".into(),
                meta: JobMeta {
                    tag: Some("scout".into()),
                    session_id: Some("sess_w1".into()),
                    agent: Some("worker".into()),
                    provider: Some("openai".into()),
                    model: Some("gpt-5".into()),
                    effort: Some("high".into()),
                    fast: Some(true),
                    ..JobMeta::default()
                },
                ..NewJob::default()
            })
            .unwrap();
        let workers = Arc::new(StubWorkers::new(WorkerFacts {
            id: "sess_w1".into(),
            provider: Some("openai".into()),
            model: Some("gpt-5".into()),
            effort: None,
            fast: false,
            status: Some("running".into()),
            ..WorkerFacts::default()
        }));
        let views = JobViews::new(board, Arc::new(StubRegistry::default()), workers, clock);
        let card = views.card(&task_id, &Scope::default(), false).await.expect("card");
        assert_eq!(
            (card.view.provider.as_deref(), card.view.model.as_deref(), card.view.effort.as_deref(), card.view.fast),
            (Some("openai"), Some("gpt-5"), None, Some(false))
        );
    }

    #[tokio::test]
    async fn list_resolves_running_turn_stage_and_normalizes_mixed_stamps() {
        struct ListWorkers(Vec<(String, WorkerFacts)>);
        #[async_trait]
        impl Workers for ListWorkers {
            async fn session(&self, id: &str) -> Option<WorkerFacts> {
                self.0.iter().find(|(_, f)| f.id == id).map(|(_, f)| f.clone())
            }
            fn live(&self, _: &str) -> WorkerLive {
                WorkerLive::default()
            }
            async fn entries(&self, _: bool, _: &Scope) -> Vec<(String, WorkerFacts)> {
                self.0.clone()
            }
            async fn left_commands(&self, session_ids: &[String]) -> Vec<Vec<String>> {
                session_ids.iter().map(|id| if id == "sess_idle" { vec!["task-1 running 1h: poll".into()] } else { Vec::new() }).collect()
            }
        }
        let clock: Arc<dyn Clock> = Arc::new(FixedClock);
        let board = JobBoard::new(clock.clone(), None, None);
        let task_id = board
            .register(NewJob {
                operation: "spawn".into(),
                meta: JobMeta { tag: Some("busy".into()), session_id: Some("sess_busy".into()), ..JobMeta::default() },
                ..NewJob::default()
            })
            .unwrap();
        board.set_turn_stage(&task_id, TurnStage::Opening);
        let workers = Arc::new(ListWorkers(vec![
            (
                "busy".into(),
                WorkerFacts {
                    id: "sess_busy".into(),
                    status: Some("running".into()),
                    updated_at: Some(Stamp::Text("2026-11-10T00:00:00.000Z".into())),
                    ..WorkerFacts::default()
                },
            ),
            (
                "idle-iso".into(),
                WorkerFacts {
                    id: "sess_idle".into(),
                    status: Some("idle".into()),
                    updated_at: Some(Stamp::Text("2026-11-01T00:00:00.000Z".into())),
                    ..WorkerFacts::default()
                },
            ),
        ]));
        let views = JobViews::new(board, Arc::new(StubRegistry::default()), workers, clock);
        let rows = views
            .list(&Scope::default(), ListOptions { scan_sessions: false, include_idle: true, include_closed: true, include_terminal: false })
            .await
            .unwrap();
        let busy = rows.iter().find(|r| r.tag == "busy").expect("busy row");
        assert_eq!(busy.last_progress.as_deref(), Some("opening the worker session"));
        assert!(busy.stamp.parse::<i64>().is_ok(), "expected epoch ms stamp, got {}", busy.stamp);
        let idle = rows.iter().find(|r| r.tag == "idle-iso").expect("idle row");
        assert_eq!(idle.last_progress.as_deref(), Some("idle"));
        assert_eq!((idle.commands.as_slice(), busy.commands.len()), (&["task-1 running 1h: poll".to_owned()][..], 0));
        assert!(idle.stamp.parse::<i64>().is_ok(), "expected epoch ms stamp, got {}", idle.stamp);
        assert!(busy.stamp.parse::<i64>().unwrap() > idle.stamp.parse::<i64>().unwrap());
    }

    #[tokio::test]
    async fn live_job_card_aligns_worker_status_and_stage_for_active_turn_stages() {
        let clock: Arc<dyn Clock> = Arc::new(FixedClock);
        let board = JobBoard::new(clock.clone(), None, None);
        let task_id = board
            .register(NewJob {
                operation: "send".into(),
                meta: JobMeta { tag: Some("scout".into()), session_id: Some("sess_w1".into()), ..JobMeta::default() },
                ..NewJob::default()
            })
            .unwrap();
        board.set_turn_stage(&task_id, TurnStage::Opening);
        let workers = Arc::new(StubWorkers::new(WorkerFacts { id: "sess_w1".into(), status: Some("idle".into()), ..WorkerFacts::default() }));
        let views = JobViews::new(board, Arc::new(StubRegistry::default()), workers, clock);
        let card = views.card(&task_id, &Scope::default(), false).await.expect("card");
        assert_eq!(card.view.worker_status.as_deref(), Some("running"));
        assert_eq!(card.view.stage.as_deref(), Some("opening"));
        assert_eq!(card.view.worker_stage.as_deref(), Some("opening"));
    }

    fn lead(id: &str) -> Scope {
        Scope { caller_session_id: Some(id.into()), host_pid: None }
    }

    fn live(stage: &str, activity: Option<ResponseActivity>) -> WorkerLive {
        WorkerLive {
            runtime_stage: Some(stage.into()),
            snapshot: Some(Snapshot { stage: Some(stage.into()), response_activity: activity, ..Snapshot::default() }),
            ..WorkerLive::default()
        }
    }

    fn add_job(board: &JobBoard, owner: Option<&str>, tag: Option<&str>, session_id: Option<&str>) -> String {
        board
            .register(NewJob {
                operation: "spawn".into(),
                owner: JobOwner { caller_session_id: owner.map(str::to_owned), ..JobOwner::default() },
                meta: JobMeta { tag: tag.map(str::to_owned), session_id: session_id.map(str::to_owned), ..JobMeta::default() },
                ..NewJob::default()
            })
            .unwrap()
    }

    #[tokio::test]
    async fn response_activity_renders_live_phases_on_agent_status_views() {
        let clock: Arc<dyn Clock> = Arc::new(FixedClock);
        let board = JobBoard::new(clock.clone(), None, None);
        let task_id = add_job(&board, Some("lead"), Some("scout"), Some("sess_w1"));
        board.set_turn_stage(&task_id, TurnStage::Started);
        let workers = Arc::new(StubWorkers::new(WorkerFacts { id: "sess_w1".into(), status: Some("running".into()), ..WorkerFacts::default() }));
        let registry = Arc::new(StubRegistry(vec![
            ("fallback", "sess_fb", "lead"),
            ("colliding", "sess_reviewer", "lead"),
            ("sess_reviewer", "sess_lead_rev", "lead"),
            ("sess_reviewer", "sess_other_rev", "other"),
        ]));
        let views = JobViews::new(board, registry, workers.clone(), clock);
        let show = |query: Value| {
            let views = &views;
            async move { render_task(&views.get_job_or_worker(&query, &lead("lead"), false).await.unwrap().view, true) }
        };
        let act = |phase, since, last| Some(ResponseActivity { phase, since, last_stream_activity_at: last });

        for (stage, activity, want, forbid) in [
            ("requesting", act("waiting", NOW - 14_000, 0), "response_phase: waiting (14s)", Some("last_provider_frame:")),
            ("tool_running", act("thinking", NOW - 3_000, NOW), "response_phase: thinking (3s)", Some("tool running")),
            ("streaming", act("thinking", NOW - 192_000, NOW - 2_000), "response_phase: thinking (3m12s)\nlast_provider_frame: 2023-11-14 22:13:18Z", None),
            ("streaming", act("streaming", NOW + 5_000, NOW), "response_phase: streaming (0s)", None),
            ("streaming", act("quiet", 0, 0), "response_phase: quiet\n", Some("response_phase: quiet (")),
        ] {
            *workers.live.lock().unwrap() = live(stage, activity);
            let text = show(json!({ "task_id": task_id })).await;
            assert!(text.contains(want), "missing {want:?} in:\n{text}");
            assert!(forbid.is_none_or(|f| !text.contains(f)), "unexpected {forbid:?} in:\n{text}");
        }
        *workers.live.lock().unwrap() = live("streaming", None);
        assert!(!show(json!({ "task_id": task_id })).await.contains("response_phase:"));

        *workers.live.lock().unwrap() = live("streaming", act("thinking", NOW - 14_000, 0));
        assert!(show(json!({ "tag": "fallback" })).await.contains("response_phase: thinking (14s)"));
        let rev = views.get_job_or_worker(&json!({ "tag": "sess_reviewer" }), &lead("lead"), false).await.unwrap();
        assert_eq!((rev.session_id.as_deref(), rev.view.tag.as_deref()), (Some("sess_lead_rev"), Some("sess_reviewer")));
        assert!(render_task(&rev.view, true).contains("response_phase: thinking (14s)"));
        assert_eq!(views.get_job_or_worker(&json!({ "sessionId": "sess_fb" }), &lead("lead"), false).await.unwrap().session_id.as_deref(), Some("sess_fb"));
        workers.calls.store(0, Ordering::SeqCst);
        assert!(views.get_job_or_worker(&json!({ "tag": "sess_reviewer" }), &lead("third"), false).await.is_err());
        assert_eq!(workers.calls.load(Ordering::SeqCst), 0);
        workers.facts.lock().unwrap().status = Some("idle".into());
        assert!(!show(json!({ "tag": "fallback" })).await.contains("response_phase:"));
    }

    #[tokio::test]
    async fn response_activity_omitted_for_inactive_unowned_and_unauthorized_agent_views() {
        mixdog_rt::testing::tokens();
        let clock: Arc<dyn Clock> = Arc::new(FixedClock);
        let board = JobBoard::new(clock.clone(), None, None);
        let task_id = add_job(&board, Some("lead"), Some("scout"), Some("sess_w1"));
        let spawning_id = add_job(&board, Some("lead"), Some("fresh"), None);
        let unowned_id = add_job(&board, None, None, Some("sess_unowned"));
        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
        let pre_admit_id = board
            .start(
                NewJob {
                    operation: "send".into(),
                    owner: JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() },
                    meta: JobMeta { session_id: Some("sess_w1".into()), ..JobMeta::default() },
                    ..NewJob::default()
                },
                |_| async move {
                    let _ = release_rx.await;
                    Ok(None)
                },
            )
            .unwrap();
        let thinking = Some(ResponseActivity { phase: "thinking", since: NOW - 14_000, last_stream_activity_at: NOW - 2_000 });
        let workers = Arc::new(StubWorkers::new(WorkerFacts { id: "sess_w1".into(), status: Some("running".into()), ..WorkerFacts::default() }));
        *workers.live.lock().unwrap() = live("streaming", thinking);
        let handle: Arc<dyn Workers> = workers.clone();
        board.set_workers(Arc::downgrade(&handle));
        let registry = Arc::new(StubRegistry(vec![("scout", "sess_w1", "lead"), ("pruned", "sess_p", "lead")]));
        let views = JobViews::new(board.clone(), registry, workers.clone(), clock);
        workers.calls.store(0, Ordering::SeqCst);
        for query in [
            json!({ "task_id": task_id }),
            json!({ "tag": "scout" }),
            json!({ "sessionId": "sess_w1" }),
            json!({ "tag": "pruned" }),
            json!({ "sessionId": "sess_p" }),
        ] {
            assert!(views.get_job_or_worker(&query, &lead("other"), false).await.is_err(), "{query}");
        }
        assert_eq!(workers.calls.load(Ordering::SeqCst), 0);

        // Stage-less `register` (e.g. drained queued follow-up) shows live activity; pre-admission `start` does not until Started.
        assert!(views.card(&task_id, &lead("lead"), false).await.unwrap().view.response_activity.is_some());
        assert!(AgentTasks::view(&board, &ThreadId::from("lead"), &task_id).unwrap().text.contains("response_phase: thinking"));
        assert_eq!(views.card(&pre_admit_id, &lead("lead"), false).await.unwrap().view.response_activity, None);
        workers.calls.store(0, Ordering::SeqCst);
        assert!(!AgentTasks::view(&board, &ThreadId::from("lead"), &pre_admit_id).unwrap().text.contains("response_phase:"));
        assert_eq!(workers.calls.load(Ordering::SeqCst), 0);
        board.set_turn_stage(&pre_admit_id, TurnStage::Started);
        assert!(views.card(&pre_admit_id, &lead("lead"), false).await.unwrap().view.response_activity.is_some());
        drop(release_tx);

        board.set_turn_stage(&task_id, TurnStage::Waiting);
        assert_eq!(views.card(&task_id, &lead("lead"), false).await.unwrap().view.response_activity, None);
        board.set_turn_stage(&task_id, TurnStage::Started);
        for state in [live("tool_running", None), live("resource_wait", thinking), live("idle", thinking), WorkerLive::default()] {
            *workers.live.lock().unwrap() = state;
            assert_eq!(views.card(&task_id, &lead("lead"), false).await.unwrap().view.response_activity, None);
        }
        *workers.live.lock().unwrap() = live("streaming", thinking);
        workers.facts.lock().unwrap().closed = true;
        assert_eq!(views.card(&task_id, &lead("lead"), false).await.unwrap().view.response_activity, None);
        workers.facts.lock().unwrap().closed = false;
        assert_eq!(views.card(&unowned_id, &lead("lead"), false).await.unwrap().view.response_activity, None);

        assert!(board.complete(&task_id, Completion::new("completed")));
        workers.calls.store(0, Ordering::SeqCst);
        assert_eq!(views.card(&spawning_id, &lead("lead"), false).await.unwrap().view.response_activity, None);
        assert_eq!(views.card(&task_id, &lead("lead"), false).await.unwrap().view.response_activity, None);
        assert_eq!(workers.calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn agent_board_task_view_is_scoped_non_owning_and_agent_only() {
        let clock: Arc<dyn Clock> = Arc::new(FixedClock);
        let board = JobBoard::new(clock.clone(), None, None);
        let task_id = add_job(&board, Some("lead"), Some("scout"), Some("sess_w1"));
        let unowned_id = add_job(&board, None, None, Some("sess_w1"));
        let text = |b: &JobBoard, who: &str, id: &str| AgentTasks::view(b, &ThreadId::from(who), id).map(|v| v.text);
        board.set_turn_stage(&task_id, TurnStage::Started);
        assert!(!text(&board, "lead", &task_id).unwrap().contains("response_phase:"));

        let workers = Arc::new(StubWorkers::new(WorkerFacts::default()));
        *workers.live.lock().unwrap() =
            live("streaming", Some(ResponseActivity { phase: "thinking", since: NOW - 14_000, last_stream_activity_at: NOW - 2_000 }));
        let handle: Arc<dyn Workers> = workers.clone();
        board.set_workers(Arc::downgrade(&handle));

        let owned = text(&board, "lead", &task_id).unwrap();
        assert!(owned.contains("\nstatus: running\nresponse_phase: thinking (14s)\nlast_provider_frame: 2023-11-14 22:13:18Z\nstarted: "), "{owned}");

        workers.calls.store(0, Ordering::SeqCst);
        assert!(text(&board, "other", &task_id).is_none());
        assert!(!text(&board, "lead", &unowned_id).unwrap().contains("response_phase:"));
        assert_eq!(workers.calls.load(Ordering::SeqCst), 0);

        board.set_turn_stage(&task_id, TurnStage::Waiting);
        assert!(!text(&board, "lead", &task_id).unwrap().contains("response_phase:"));
        assert!(board.complete(&task_id, Completion::new("completed")));

        let tool_board = JobBoard::of_tool_calls(clock, None);
        tool_board.set_workers(Arc::downgrade(&handle));
        let call_id = add_job(&tool_board, Some("lead"), None, Some("sess_w1"));
        workers.calls.store(0, Ordering::SeqCst);
        assert!(!text(&board, "lead", &task_id).unwrap().contains("response_phase:"));
        assert!(!text(&tool_board, "lead", &call_id).unwrap().contains("response_phase:"));
        assert_eq!(workers.calls.load(Ordering::SeqCst), 0);

        drop(handle);
        assert_eq!(Arc::strong_count(&workers), 1);
        drop(workers);
        let after_id = add_job(&board, Some("lead"), None, Some("sess_w1"));
        board.set_turn_stage(&after_id, TurnStage::Started);
        assert!(!text(&board, "lead", &after_id).unwrap().contains("response_phase:"));
    }
}
