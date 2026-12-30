//! Rows whose turn a process exit or restart ended (1.4.5 `worker-index/restart-settlement.mjs`
//! with `row-liveness.mjs`): stale active rows settle at startup and on later sweeps, as failed
//! (`process-restart`) when another process ran their turn and as idle otherwise; an approval wait
//! left behind by a runtime that is gone clears; and the failures still owed to their owner are
//! listed and stamped once told.
//!
//! The recorded Node run is `fixtures/restart-settlement/golden.json`
//! (`record-restart-settlement.mjs`).

use mixdog_agent::agent_tool::board::Completion;
use mixdog_agent::agent_tool::board::JobBoard;
use mixdog_agent::agent_tool::board::JobMeta;
use mixdog_agent::agent_tool::board::JobOwner;
use mixdog_agent::agent_tool::board::NewJob;
use mixdog_agent::agent_tool::scope::positive_int;
use mixdog_agent::agent_tool::stamp::iso_from_ms;
use serde_json::Value;

use super::*;

/// `PROCESS_RESTART_FAILURE`.
pub const PROCESS_RESTART_FAILURE: &str = "process-restart";

/// `WORKER_POOL_FRESH_MS`: an active row whose own stamp is this recent still has a worker.
const FRESH_MS: i64 = 2 * 60 * 1000;

/// Whether a process exists (`process.kill(pid, 0)`; a permission error means it does).
pub trait ProcessProbe: Send + Sync {
    fn alive(&self, pid: u64) -> bool;
    /// The start mark of the process that has the id `pid` now ([`AgentRegistry::set_own_start`]); `None` when it cannot be told.
    fn start_mark(&self, _pid: u64) -> Option<String> {
        None
    }
}

/// What the settlement reads of the running daemon.
pub struct Liveness<'a> {
    pub probe: &'a dyn ProcessProbe,
    /// `process.pid`.
    pub own_pid: u64,
    /// `mgr.isSessionTurnInFlight(sessionId)`.
    pub running: &'a (dyn Fn(&str) -> bool + Sync),
    pub reap: &'a dyn ReapWindow,
    pub now_ms: i64,
}

fn is_cancelled_status(text: &str) -> bool {
    if text.eq_ignore_ascii_case("cancelled") || text.eq_ignore_ascii_case("canceled") || text.eq_ignore_ascii_case("killed") {
        return true;
    }
    let Some(rest) = text.get(..6).filter(|prefix| prefix.eq_ignore_ascii_case("cancel")).map(|_| &text[6..]) else {
        return false;
    };
    let rest = rest.strip_prefix(|c: char| c == '-' || c == '_' || mixdog_js::is_js_space(c)).unwrap_or(rest);
    rest.eq_ignore_ascii_case("unconfirmed") || rest.eq_ignore_ascii_case("pending")
}

fn is_active_status(text: &str) -> bool {
    if text.eq_ignore_ascii_case("connecting")
        || text.eq_ignore_ascii_case("requesting")
        || text.eq_ignore_ascii_case("streaming")
        || text.eq_ignore_ascii_case("running")
        || text.eq_ignore_ascii_case("queued")
        || text.eq_ignore_ascii_case("pending")
        || text.eq_ignore_ascii_case("starting")
        || text.eq_ignore_ascii_case("cancelling")
    {
        return true;
    }
    let Some(rest) = text.get(..4).filter(|prefix| prefix.eq_ignore_ascii_case("tool")).map(|_| &text[4..]) else {
        return false;
    };
    let rest = rest.strip_prefix(|c: char| c == '-' || c == '_' || mixdog_js::is_js_space(c)).unwrap_or(rest);
    rest.eq_ignore_ascii_case("running")
}

/// `isActiveWorkerRow`: `status` decides, `stage` only for a row with no status; a cancel in either is
/// not work.
pub fn is_active_worker_row(row: &Row) -> bool {
    let status = clean(row.get("status"));
    if is_cancelled_status(&status) {
        return false;
    }
    if !status.is_empty() && !is_active_status(&status) {
        return false;
    }
    let stage = clean(row.get("stage"));
    !is_cancelled_status(&stage) && (!status.is_empty() || is_active_status(&stage))
}

/// Whether another process than this one may have written `row`: it names another pid, or a start mark to tell a former process
/// by whose pid this one got.
pub(super) fn runtime_may_be_foreign(row: &Row, own_pid: u64) -> bool {
    let id = Some(mixdog_js::to_number_of(row.get("runtimePid"))).filter(|n| !n.is_nan()).unwrap_or(0.0);
    id > 0.0 && (id != own_pid as f64 || !clean(row.get(RUNTIME_START)).is_empty())
}

impl Liveness<'_> {
    /// `runtimeAlive(pid)`: an unknown pid, and this process, are alive. A process that got the pid after the row's own ended is
    /// not the row's, whether it is this one or any other program.
    fn alive(&self, row: &Row) -> bool {
        let id = Some(mixdog_js::to_number_of(row.get("runtimePid"))).filter(|n| !n.is_nan()).unwrap_or(0.0);
        if id <= 0.0 {
            return true;
        }
        let start = clean(row.get(RUNTIME_START));
        let same = start.is_empty() || self.probe.start_mark(id as u64).is_none_or(|now| now == start);
        same && (id == self.own_pid as f64 || self.probe.alive(id as u64))
    }

    /// `runtimeDied(row)`.
    fn died(&self, row: &Row) -> bool {
        positive_int(row.get("runtimePid")).is_some() && !self.alive(row)
    }

    /// `isStaleApprovalWait(row)`.
    fn stale_wait(&self, row: &Row) -> bool {
        truthy(row.get("awaitingUser")) && !self.alive(row)
    }

    /// `liveness.isStaleActive(row, now)`.
    fn stale_active(&self, row: &Row) -> bool {
        if !is_active_worker_row(row) {
            return false;
        }
        if self.died(row) {
            return true;
        }
        if (self.running)(&clean(row.get("sessionId"))) {
            return false;
        }
        let updated = mixdog_js::time::date_parse(&clean(row.get("updatedAt")));
        let updated = if updated.is_nan() { 0 } else { updated as i64 };
        !(updated > 0 && self.now_ms - updated <= FRESH_MS)
    }

    fn terminal_reap_at(&self, row: &Row) -> Value {
        let ms = self.reap.terminal_reap_ms(&clean(row.get("provider")));
        if ms.is_finite() { Value::String(iso_from_ms(self.now_ms + ms as i64)) } else { Value::Null }
    }

    /// `liveness.idleRow(row, now, touch)`: the row settled to idle; an idle worker waits on nobody, so a
    /// persisted approval wait drops too.
    fn idle_row(&self, row: &Row, touch: bool) -> Row {
        let stamp = iso_from_ms(self.now_ms);
        let mut out = row.clone();
        out.shift_remove("awaitingUser");
        let kept = |key: &str| Some(clean(row.get(key))).filter(|s| !s.is_empty());
        out.insert("status".into(), "idle".into());
        out.insert("stage".into(), "idle".into());
        out.insert("turnStartedAt".into(), Value::Null);
        out.insert(
            "finishedAt".into(),
            Value::String(if touch { stamp.clone() } else { kept("finishedAt").or_else(|| kept("updatedAt")).unwrap_or_else(|| stamp.clone()) }),
        );
        out.insert("updatedAt".into(), Value::String(if touch { stamp.clone() } else { kept("updatedAt").unwrap_or(stamp) }));
        out.insert("reapAt".into(), if touch { self.terminal_reap_at(row) } else { kept("reapAt").map_or_else(|| self.terminal_reap_at(row), Value::String) });
        out
    }

    /// `liveness.failedRow`.
    fn failed_row(&self, row: &Row, reason: &str, touch: bool) -> Row {
        let mut out = self.idle_row(row, touch);
        out.insert("status".into(), "failed".into());
        out.insert("stage".into(), "failed".into());
        out.insert("failureReason".into(), reason.into());
        out
    }
}

/// `recoverStaleWorkerRows({ deadOnly })` over the rows of every session: the rows that change (by
/// session id) and whether anything was stale.
pub fn settle_rows(rows: &[(String, Row)], dead_only: bool, live: &Liveness<'_>) -> (Vec<(String, Row)>, bool) {
    let mut any = false;
    let mut changed = Vec::new();
    for (session, row) in rows {
        let stale = if dead_only { is_active_worker_row(row) && live.died(row) } else { live.stale_active(row) };
        if stale {
            any = true;
            let elsewhere = positive_int(row.get("runtimePid")).is_some_and(|pid| pid != live.own_pid) || live.died(row);
            let next = if elsewhere { live.failed_row(row, PROCESS_RESTART_FAILURE, false) } else { live.idle_row(row, false) };
            // `idle_row` (and `failed_row`) already clears `awaitingUser`.
            if next != *row {
                changed.push((session.clone(), next));
            }
        } else if live.stale_wait(row) {
            any = true;
            let mut next = row.clone();
            next.shift_remove("awaitingUser");
            if next != *row {
                changed.push((session.clone(), next));
            }
        }
    }
    (changed, any)
}

/// `isUnnotifiedRestartFailure(row)`.
pub fn is_unnotified_restart_failure(row: &Row) -> bool {
    is_restart_failure(row) && !clean(row.get("ownerSessionId")).is_empty() && !truthy(row.get("restartNotified"))
}

/// The task `row` ended with and whose owner has not stored its report; empty when none is owed.
pub(super) fn owed_report(row: &Row) -> String {
    if clean(row.get("ownerSessionId")).is_empty() { String::new() } else { clean(row.get(REPORT_OWED)) }
}

pub(super) fn is_restart_failure(row: &Row) -> bool {
    row.get("status").and_then(Value::as_str) == Some("failed") && row.get("failureReason").and_then(Value::as_str) == Some(PROCESS_RESTART_FAILURE)
}

impl AgentRegistry {
    fn pool_rows(maps: Vec<(String, Row)>) -> Vec<(String, Row)> {
        maps.into_iter().filter(|(_, row)| !is_lead_pool_agent(row.get("agent"))).collect()
    }

    /// `recoverStaleWorkerRows({ deadOnly })`: settles what is stale and writes the changed rows;
    /// `Ok(false)` when nothing was stale.
    pub async fn recover_stale_worker_rows(&self, dead_only: bool, live: &Liveness<'_>) -> Result<bool, String> {
        self.worker_rows_open().await?;
        self.settle_stale_rows(dead_only, live).await
    }

    /// The restart's settlement of a start that held the worker rows ([`Self::hold_worker_rows`]): the rows read whole
    /// from the store (which answers once every session that could hold one is projected, or with the failure of one that
    /// was not), [`Self::recover_stale_worker_rows`] over exactly those, and its writes awaited. Only then is a view of the
    /// rows published: every reader that waited reads. A settlement that fails publishes none: its failure is that of every
    /// reader that awaited it, and of every read of this start after it.
    pub async fn recover_held_worker_rows(&self, dead_only: bool, live: &Liveness<'_>) -> Result<bool, String> {
        let settled = self.settle_stale_rows(dead_only, live).await;
        let stored = self.store.settled().await;
        let outcome = settled.and_then(|any| stored.map(|()| any));
        self.rows_held.send_replace(match &outcome {
            Ok(_) => super::Settlement::Open,
            Err(why) => super::Settlement::Failed(format!("the stored worker rows could not be settled once the index held them: {why}")),
        });
        outcome
    }

    async fn settle_stale_rows(&self, dead_only: bool, live: &Liveness<'_>) -> Result<bool, String> {
        let rows = Self::pool_rows(self.store.settlement_worker_maps(dead_only, live.own_pid).await?);
        let (changed, any) = settle_rows(&rows, dead_only, live);
        let watchdog = self.watchdog_exit.get();
        for (session, mut row) in changed {
            if let Some((pid, cause)) = watchdog
                && is_restart_failure(&row)
                && positive_int(row.get("runtimePid")) == Some(*pid)
            {
                let ended = restart_notification_id(&row);
                row.insert(RESTART_CAUSE.into(), serde_json::json!({ "for": ended, "text": cause }));
            }
            self.store.write(&session, Some(row));
        }
        Ok(any)
    }

    async fn restart_failure_rows(&self, unnotified_only: bool) -> Result<Vec<(String, Row)>, String> {
        Ok(Self::pool_rows(self.store.restart_failure_worker_maps(unnotified_only).await?)
            .into_iter()
            .filter(|(_, row)| if unnotified_only { is_unnotified_restart_failure(row) } else { is_restart_failure(row) })
            .collect())
    }

    /// The start mark every row this process writes names beside its pid. Set once, at start, before any row is written.
    pub fn set_own_start(&self, mark: String) {
        let _ = self.own_start.set(mark);
    }

    /// Whether this process wrote `row`.
    fn is_own(&self, row: &Row) -> bool {
        let start = clean(row.get(RUNTIME_START));
        positive_int(row.get("runtimePid")) == Some(u64::from(std::process::id())) && (start.is_empty() || self.own_start.get().is_none_or(|own| *own == start))
    }

    /// The rows whose task ended in an earlier process that did not live to see its report stored. This process brings its own.
    async fn untold_reports(&self) -> Result<Vec<(String, Row)>, String> {
        let rows = Self::pool_rows(self.store.restart_failure_worker_maps(true).await?);
        Ok(rows.into_iter().filter(|(_, row)| !is_active_worker_row(row) && !owed_report(row).is_empty() && !self.is_own(row)).collect())
    }

    /// The report of `task` needs no telling any more: the row of its worker `session` lets go of it.
    pub fn report_settled(self: &Arc<Self>, session: &str, task: &str) {
        if !self.let_go_where_held(session, task) {
            let (registry, session, task) = (self.clone(), session.to_owned(), task.to_owned());
            drop(mixdog_rt::spawn("agent-report-settled", mixdog_rt::TaskClass::Work, async move {
                if let Err(error) = registry.let_go_of_report(&session, &task).await {
                    tracing::warn!(%error, "[agent] a report's owner was told, but its row still owes it");
                }
            }));
        }
    }

    /// Lets go of the report of `task` on the row this process holds of `session`; `false` when it holds none.
    fn let_go_where_held(&self, session: &str, task: &str) -> bool {
        let mut st = self.lock();
        let Some(mut map) = st.map(session).cloned() else { return false };
        if clean(map.get(REPORT_OWED)) == task {
            map.shift_remove(REPORT_OWED);
            self.persist(&mut st, session, Some(map));
        }
        true
    }

    async fn let_go_of_report(&self, session: &str, task: &str) -> Result<(), String> {
        self.store.settled().await?;
        let rows = self.store.worker_maps_by_ids(&[session.to_owned()]).await?;
        // The next write of a row held here starts from the held one, whatever the store has.
        if self.let_go_where_held(session, task) {
            return Ok(());
        }
        for (id, mut row) in rows {
            if id == session && clean(row.get(REPORT_OWED)) == task {
                row.shift_remove(REPORT_OWED);
                self.store.write(session, Some(row));
            }
        }
        Ok(())
    }

    /// The previous process `pid` was ended by the stall watchdog: the rows its end fails carry `cause`, and their failure and
    /// notice say it. Set once, at start, before the rows are settled.
    pub fn note_watchdog_exit(&self, pid: u64, cause: String) {
        let _ = self.watchdog_exit.set((pid, cause));
    }

    /// Resolves once every row write made before the call was put or refused: `Err` when one was not stored.
    pub async fn worker_rows_stored(&self) -> Result<(), String> {
        self.store.settled().await
    }

    /// `pendingRestartFailures()`: the rows whose turn a restart ended and whose owner has not been told. It reads once the
    /// store holds this process's earlier writes, as Node's reads the projection its writes change at once: the rows
    /// [`Self::recover_stale_worker_rows`] just settled are listed, a row an earlier pass stamped is not. A write the store
    /// refused is reported by its writer; the read then answers what is stored.
    pub async fn pending_restart_failures(&self) -> Result<Vec<(String, Row)>, String> {
        self.worker_rows_open().await?;
        let _ = self.store.settled().await;
        self.restart_failure_rows(true).await
    }

    /// The executions a completion for `owner` can still name from the stored rows: the task of every row of its agents
    /// whose restart notice is not stamped, under its own id and under its restart notice's. A row a restart has not
    /// settled yet is among them, whatever its status says.
    pub async fn held_notices(&self, owner: &str) -> Result<Vec<String>, String> {
        self.store.settled().await?;
        let rows = Self::pool_rows(self.store.owner_notice_worker_maps(owner).await?);
        let owed = rows.iter().filter(|(_, row)| clean(row.get("ownerSessionId")) == owner && !truthy(row.get("restartNotified")));
        Ok(owed.flat_map(|(_, row)| [clean(row.get("task_id")), restart_notification_id(row)]).filter(|id| !id.is_empty()).collect())
    }

    /// `markRestartNotified(rows)`: stamp them, once their notification is durably queued; a row that
    /// changed meanwhile is left alone.
    pub async fn mark_restart_notified(&self, sessions: &[String], stamp: &str) -> Result<(), String> {
        self.worker_rows_open().await?;
        if sessions.is_empty() {
            return Ok(());
        }
        let rows = Self::pool_rows(self.store.worker_maps_by_ids(sessions).await?);
        for (session, row) in rows {
            if sessions.contains(&session) && is_unnotified_restart_failure(&row) {
                let mut next = row;
                next.insert("restartNotified".into(), stamp.into());
                self.store.write(&session, Some(next));
            }
        }
        Ok(())
    }
}

/// `RESTART_FAILURE_ERROR`.
const RESTART_FAILURE_ERROR: &str = "process restart: the daemon restarted while this agent task was running";

/// What ended the process a restart failure's turn ran in, when it was known ([`AgentRegistry::note_watchdog_exit`]): `text`,
/// for the ended task `for` names ([`restart_notification_id`]). A later task of the row's worker writes over the row's other
/// fields and leaves this one, so it holds only for that task.
const RESTART_CAUSE: &str = "restartCause";

/// The failure a restart leaves on the row's task: [`RESTART_FAILURE_ERROR`], or the known cause.
fn restart_failure_error(row: &Row) -> String {
    let cause = row.get(RESTART_CAUSE).filter(|cause| cause.get("for").and_then(Value::as_str) == Some(restart_notification_id(row).as_str()));
    match cause.and_then(|cause| cause.get("text")).and_then(Value::as_str).filter(|cause| !cause.is_empty()) {
        Some(cause) => format!("process restart: {cause}"),
        None => RESTART_FAILURE_ERROR.to_owned(),
    }
}

/// `restartNotificationId(row)`: the stable dedup id of one lost task's notification; a row that never
/// recorded a task id falls back to its session and settle time.
pub fn restart_notification_id(row: &Row) -> String {
    let task = clean(row.get("task_id"));
    format!("restart:{}", if task.is_empty() { format!("{}:{}", clean(row.get("sessionId")), clean(row.get("finishedAt"))) } else { task })
}

/// `registerFailedTask(row)`: lets `agent status <id>` resolve the lost task after the restart. A row
/// that never recorded a task id, or whose id the board already holds, registers nothing. The
/// completion is acknowledged and not announced (the queued notification above is the announcement).
pub fn register_failed_task(board: &JobBoard, row: &Row) {
    let task = clean(row.get("task_id"));
    if task.is_empty() || board.get(&task, &Scope::default()).is_some() {
        return;
    }
    let owner = Some(clean(row.get("ownerSessionId")));
    let kept = |key: &str| Some(clean(row.get(key))).filter(|s| !s.is_empty());
    let registered = board.register(NewJob {
        task_id: Some(task.clone()),
        operation: "restart".into(),
        label: kept("tag"),
        owner: JobOwner { caller_session_id: owner.clone(), owner_session_id: owner, host_pid: positive_int(row.get("clientHostPid")) },
        meta: JobMeta {
            tag: kept("tag"),
            session_id: kept("sessionId"),
            agent: kept("agent"),
            provider: kept("provider"),
            model: kept("model"),
            preset: kept("preset"),
            effort: kept("effort"),
            ..JobMeta::default()
        },
        ..NewJob::default()
    });
    // A task the board refused is a status lookup that finds nothing, as Node's best-effort catch.
    if registered.is_err() {
        return;
    }
    board.complete(
        &task,
        Completion {
            error: Some(restart_failure_error(row)),
            notify: false,
            terminal_reason: Some(PROCESS_RESTART_FAILURE.into()),
            ..Completion::new("failed")
        },
    );
    board.acknowledge(&task);
}

impl AgentRegistry {
    /// `flushActiveWorkerRows()` at process exit: the rows this process wrote as active and still holds
    /// as active settle as failed (`process-restart`, stamped now), so a crash of the host never leaves
    /// them running; a row another process took over is left alone. The caller then awaits
    /// `StoreWorkers::marks` reaching its accepted count for the writes to reach the headers.
    pub fn flush_active_worker_rows(&self, live: &Liveness<'_>) {
        let mut st = self.lock();
        let keys: Vec<String> = st.active.drain().collect();
        for key in keys {
            let Some(current) = st.map(&key).cloned() else { continue };
            if positive_int(current.get("runtimePid")) != Some(live.own_pid) || !is_active_worker_row(&current) {
                continue;
            }
            self.persist(&mut st, &key, Some(live.failed_row(&current, PROCESS_RESTART_FAILURE, true)));
        }
        // `flushActiveLeadRows`: a Lead row this process holds running goes idle, stamped now (a Lead's turn is not an agent
        // task: nothing is owed to anyone).
        let leads: Vec<(String, Row)> = st
            .lead_rows
            .iter()
            .filter_map(|(id, row)| Some((id.clone(), row.clone()?)))
            .filter(|(_, row)| positive_int(row.get("runtimePid")) == Some(live.own_pid) && is_active_worker_row(row))
            .collect();
        for (id, row) in leads {
            self.write_lead(&mut st, &id, Some(live.idle_row(&row, true)));
        }
    }
}

/// Where a restart failure's notice goes: the owner's queue, durably and under its stable execution id, then the owner's live
/// card (`mgr.enqueuePendingMessage` + `settlePendingMessageWrites`, then `notifySessionCompletion`, `restart-notify.mjs:115-131`).
#[async_trait]
pub trait RestartNotices: Send + Sync {
    /// Resolves once the notice is stored in the owner's queue; the same `execution` queued again is one entry.
    async fn queue_durably(&self, owner: &ThreadId, execution: &str, status: &str, text: String) -> Result<(), String>;
    /// The live, best-effort card on the owner's attached views.
    async fn show(&self, owner: &ThreadId, execution: &str, status: &str, text: String);
    /// The stored result of `worker`'s last turn.
    async fn result_of(&self, _worker: &ThreadId) -> String {
        String::new()
    }
}

#[async_trait]
impl RestartNotices for crate::session::SessionDirectory {
    async fn queue_durably(&self, owner: &ThreadId, execution: &str, status: &str, text: String) -> Result<(), String> {
        self.queue_completion_durably(owner, "agent", execution, status, text).await
    }

    async fn show(&self, owner: &ThreadId, execution: &str, status: &str, text: String) {
        let meta = serde_json::json!({ "execution_surface": "agent", "execution_id": execution, "status": status });
        self.show_completion(owner, text, meta).await;
    }

    async fn result_of(&self, worker: &ThreadId) -> String {
        clean(self.stored_fields(worker, &["lastHandoff"]).await.unwrap_or_default().get("lastHandoff"))
    }
}

/// `sweepRestartFailures` (`agent-tool.mjs:107`), the first step of the maintenance pass: the rows whose worker died are settled and
/// their owners told. The registry cannot reach the processes and the owners' queues by itself; the host that can binds it.
#[async_trait]
pub trait RestartSweep: Send + Sync {
    async fn sweep(&self);
}

/// How far this process has taken one restart notice (`queued` of `restart-notify.mjs`): a notice is queued under its id once
/// per process. The owner's queue knows an id only while it holds the entry, so a notice queued again after its owner took the
/// entry is delivered again.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum NoticeStage {
    /// Being queued by a pass that has not heard its write acknowledged.
    Queueing,
    /// Queued and acknowledged; its row's stamp is what is left.
    Stored,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) struct RestartNotice {
    pub(super) session: String,
    pub(super) owner: String,
    pub(super) stage: NoticeStage,
}

/// Releases a notice still `Queueing` when its pass ends without hearing the write (a failure, or the pass dropped).
struct Queueing<'a> {
    registry: &'a AgentRegistry,
    execution: &'a str,
}

impl Drop for Queueing<'_> {
    fn drop(&mut self) {
        let mut notices = self.registry.restart_notices.lock().unwrap_or_else(|e| e.into_inner());
        if notices.get(self.execution).is_some_and(|notice| notice.stage == NoticeStage::Queueing) {
            notices.remove(self.execution);
        }
    }
}

impl AgentRegistry {
    /// The stage of `execution` in this process; `None` when it is not being queued, which this call then claims.
    fn claim_restart_notice(&self, execution: &str, session: &str, owner: &str) -> Option<NoticeStage> {
        let mut notices = self.restart_notices.lock().unwrap_or_else(|e| e.into_inner());
        let stage = notices.get(execution).map(|notice| notice.stage);
        if stage.is_none() {
            notices.insert(execution.to_owned(), RestartNotice { session: session.to_owned(), owner: owner.to_owned(), stage: NoticeStage::Queueing });
        }
        stage
    }

    fn restart_notice_stored(&self, execution: &str, session: &str, owner: &str) {
        self.restart_notices
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(execution.to_owned(), RestartNotice { session: session.to_owned(), owner: owner.to_owned(), stage: NoticeStage::Stored });
    }

    fn restart_notice_stamped(&self, execution: &str) {
        self.restart_notices.lock().unwrap_or_else(|e| e.into_inner()).remove(execution);
    }
}

/// `notifyRestartFailures()`: tells each owner, once, that its agent task died with the previous process. In Node's order
/// (`restart-notify.mjs:115-131`): the notice is stored in the owner's queue under its stable execution id first, only then is
/// the row stamped and the task registered. A failure or a crash before the stamp leaves the row owed
/// (the next pass or restart retries it, and the id makes the retry one entry); a row whose notice was refused is left for
/// the next pass, as Node's per-row catch. A notice this process is already queueing (another pass has not heard its write
/// acknowledged yet) is left to that pass, and one stored whose stamp failed is only stamped: queued again, an owner that took
/// the entry meanwhile would be told again. Returns how many owners were told.
pub async fn notify_restart_failures(registry: &AgentRegistry, notices: &dyn RestartNotices, board: &JobBoard, stamp: &str) -> Result<usize, String> {
    // The durable terminal task, not delivery of its notice, owns status visibility. Rebuild
    // even stamped failures and failures whose owner currently cannot accept a notification.
    registry.store.settled().await?;
    for (_, row) in registry.restart_failure_rows(false).await? {
        register_failed_task(board, &row);
    }
    let mut told = 0;
    for (session, row) in registry.pending_restart_failures().await? {
        let execution = restart_notification_id(&row);
        let owner_id = clean(row.get("ownerSessionId"));
        let stage = registry.claim_restart_notice(&execution, &session, &owner_id);
        if stage == Some(NoticeStage::Queueing) {
            continue;
        }
        let _queueing = (stage.is_none()).then(|| Queueing { registry, execution: &execution });
        if stage.is_none() {
            let task = clean(row.get("task_id"));
            let text = mixdog_agent::agent_tool::board::render_agent_completion(
                if task.is_empty() { &execution } else { &task },
                &clean(row.get("tag")),
                "failed",
                "",
                &restart_failure_error(&row),
                "",
            );
            let owner = ThreadId::from(owner_id.as_str());
            // The card goes first, as every completion's: the queued copy then knows its card stands for it and shows no row of
            // its own (`suppressDisplay`), where Node's queue dedups the later mirror by the same id.
            notices.show(&owner, &execution, "failed", text.clone()).await;
            crate::session::new_task::crash_gate("restart-notice-unstored");
            if let Err(error) = notices.queue_durably(&owner, &execution, "failed", text).await {
                tracing::warn!("[agent-tool] restart notification retry pending: {error}");
                continue;
            }
            registry.restart_notice_stored(&execution, &session, &owner_id);
            crate::session::new_task::crash_gate("restart-notice-stored");
        }
        registry.mark_restart_notified(&[session], stamp).await?;
        registry.restart_notice_stamped(&execution);
        told += 1;
    }
    for (session, row) in registry.untold_reports().await? {
        let (task, owner_id) = (owed_report(&row), clean(row.get("ownerSessionId")));
        let stage = registry.claim_restart_notice(&task, &session, &owner_id);
        if stage == Some(NoticeStage::Queueing) {
            continue;
        }
        let _queueing = (stage.is_none()).then(|| Queueing { registry, execution: &task });
        if stage.is_none() {
            let status = if row.get("status").and_then(Value::as_str) == Some("failed") { "failed" } else { "completed" };
            let error = if status == "failed" {
                [clean(row.get("error")), clean(row.get("failureReason"))].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(": ")
            } else {
                String::new()
            };
            let result = notices.result_of(&ThreadId::from(session.as_str())).await;
            let text = mixdog_agent::agent_tool::board::render_agent_completion(&task, &clean(row.get("tag")), status, &result, &error, "");
            let owner = ThreadId::from(owner_id.as_str());
            // Under the task's own id, as the process that ended would have told it: an owner that had stored it drops this one.
            notices.show(&owner, &task, status, text.clone()).await;
            if let Err(error) = notices.queue_durably(&owner, &task, status, text).await {
                tracing::warn!("[agent-tool] an untold report's retry is pending: {error}");
                continue;
            }
            registry.restart_notice_stored(&task, &session, &owner_id);
            crate::session::new_task::crash_gate("agent-report-stored");
        }
        registry.let_go_of_report(&session, &task).await?;
        registry.restart_notice_stamped(&task);
        told += 1;
    }
    Ok(told)
}
