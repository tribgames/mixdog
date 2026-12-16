//! Settings → General → Sessions: auto-archive of unused sessions and auto-delete of archived ones (1.4.5
//! `session-auto-retention.ts`), run in the core.
//!
//! Known difference from 1.4.5: a session made a favorite and plain again while its worktree is checked is deleted in that pass
//! (the comparison after the check reads its state, which ends unfavorited, archived and idle), where 1.4.5's lifecycle version
//! put the delete off to the next sweep.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_api::CallContext;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::Reply;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::OpId;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_config::config::Config;
use mixdog_core_domains::domains::Domains;
use mixdog_rt::CancellationToken;
use mixdog_rt::TaskClass;
use mixdog_store::sqlite::SqliteStore;
use mixdog_store::sqlite::lead::LeadFilter;
use mixdog_store::sqlite::lead::LeadRow;
use mixdog_store::sqlite::lead::decode_catalog_cursor;
use mixdog_store::sqlite::lead::encode_catalog_cursor;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::SessionDirectory;
use super::archive_trees::Adjacency;
use super::archive_trees::AdmissionGate;
use super::archive_trees::Admit;
use super::archive_trees::ArchiveTrees;
use super::archive_trees::PolicyIdentity;
use super::archive_trees::TreeOutcome;
use super::thread_settings::ConfigArchiveRetention;
use super::thread_settings::RetentionRecord;
use super::thread_settings::settle_read_cursor;

const DAY_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;
/// `AWAITING_USER_GRACE_MS`: a session waiting on the user stays out of the archive this long.
const AWAITING_USER_GRACE_MS: f64 = DAY_MS;
/// `catalog` page size of the listing the pass reads.
const PAGE: usize = 500;
const CALLER: &str = "session-auto-retention";
/// `SESSION_RETENTION_INTERVAL_MS`: how often a pass falls due.
pub const INTERVAL: Duration = Duration::from_secs(15 * 60);
/// `SESSION_RETENTION_START_DELAY_MS`: no pass in the first minutes after start: the app is being used then.
pub const START_DELAY: Duration = Duration::from_secs(10 * 60);
/// `SESSION_RETENTION_MIN_IDLE_SECONDS`: the computer counts as idle after this long without input anywhere.
pub const MIN_IDLE_SECONDS: f64 = 15.0 * 60.0;
/// `SESSION_RETENTION_PASS_CAP`: candidates examined (each may cost a fresh read, a jobs listing and a worktree check) in one pass.
pub const PASS_CAP: usize = 50;

/// `SessionRetentionPolicy`: days of no use before an archive, days archived before a delete; `0` turns the step off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    pub archive_days: i64,
    pub delete_days: i64,
}

/// What the rule reads of one listed session (Node's `DesktopSessionSummary` fields and `hasBackgroundJobs`, `isVisible`,
/// `hasScheduledResume` of its input). The live ones (`working`, `awaiting_approval`, `visible`) are the core's own state of the
/// session as the listing overlays it; the rest is the catalog row.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    pub id: String,
    /// `favoriteAt` of the row (`favorite`).
    pub favorite: bool,
    /// The id names an agent's home thread (`agentHome`).
    pub agent_home: bool,
    /// The id names a room's log (`agentRoom`).
    pub agent_room: bool,
    /// `sessionMode === 'agent'`.
    pub agent_mode: bool,
    /// `sourceType` is `schedule` or `webhook`.
    pub automation: bool,
    /// A task session a bot's run made (`taskFrom === 'run'`: `sourceType` `lead`, `sourceName` `agent:<id>@run`).
    pub task_run: bool,
    /// A sub-agent session (`agentSession`, or Node's `isAgentOnlySession`).
    pub agent_session: bool,
    /// Its own turn is in flight, or an agent's working for it (`working`, `leadWorking`, `agentWorking`).
    pub working: bool,
    /// A tool approval or question is showing (`awaitingApproval`).
    pub awaiting_approval: bool,
    /// A window (or phone) is subscribed to it: Node's `visibleSessionIds`.
    pub visible: bool,
    /// A quota resume is queued for it (`quota-resume.json`).
    pub scheduled_resume: bool,
    /// It holds background shells of its own (`jobs.count > 0` of Node's `statusFor`): the shell runtime's count of them, read with
    /// the row. A held shell another session left in a folder it sees is listed to it, but is not its own.
    pub shell_jobs: bool,
    pub archived: bool,
    /// The stamp of its archive (`archivedAt`) as the archive authority resolves it, read with the row; none when it is not
    /// archived, its header could not be read, or its state is not trusted (after the entries were lost, a state with no entry may
    /// hide a restore the user made).
    pub archived_stamp: Option<f64>,
    /// `positive(activityAt) || positive(updatedAt)`.
    pub activity_at: f64,
    /// The row's own `updatedAt`: it moves on bookkeeping `lastUsedAt` does not (Node's resident token holds both).
    pub updated_at: f64,
    /// `Number(messageCount) || 0`.
    pub message_count: f64,
    /// `readMessageCount`: the settled read cursor, none while the session was never read anywhere.
    pub read_message_count: Option<f64>,
    /// `incomingTail`: the places of the messages that arrived, when the row has one.
    pub incoming_tail: Option<Vec<f64>>,
    /// The row's own `lastUsedAt`: what the idle delete must still find on disk.
    pub last_used_at: f64,
    /// The activity stamp the session's actor compares (`sub_agent_retention::activity_at` of the row): what an archive or a
    /// delete states it judged.
    pub activity_stamp: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Archive,
    Delete,
}

/// Every listed session, and the agent-only rows read with them: the plan made on this listing reads the sub-agent sessions
/// from these (a listing of a thousand sessions is not read again for each). The pass holds it while it plans, and no longer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    pub sessions: Vec<Session>,
    pub agent_rows: AgentRows,
}

/// The daemon's idle-only delete's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdleDelete {
    pub deleted: bool,
    pub reason: Option<String>,
}

/// What the pass reads and does in the session runtime.
#[async_trait]
pub trait AutoRetentionHost: Send + Sync {
    /// The saved policy, read at each use; none when a stored value is invalid (`readSessionRetention() === null`).
    fn policy(&self) -> Option<Policy>;
    /// The policy's identity, moved by every install of a changed policy ([`PolicyIdentity`]): an archive judged under one
    /// identity is admitted only while it is current.
    fn identity(&self) -> Arc<PolicyIdentity>;
    /// `sessionRetention.load()`.
    async fn record(&self) -> Result<RetentionRecord, String>;
    /// Every listed session, with the agent-only rows read with them.
    async fn sessions(&self) -> Result<Listing, String>;
    /// One session as the listing has it now, read afresh; none when it is gone.
    async fn session(&self, id: &str) -> Result<Option<Session>, String>;
    /// `hasLiveSubSession`'s read: none when a sub-session of it is running, waiting on the user, or unarchived and active within
    /// `window_ms`; else every sub-session under it with its activity stamp. `listed`: the agent-only rows of the listing the plan
    /// is made on; none: read now (the final judgment before an archive).
    async fn sub_sessions(&self, id: &str, now: f64, window_ms: f64, listed: Option<&AgentRows>) -> Result<Option<Vec<(String, f64)>>, String>;
    async fn archive_tree(&self, id: &str, now: f64, policy: Policy, admit: Admit) -> Result<TreeOutcome, String>;
    /// The idle-only delete: refused (nothing closed or deleted) unless the session is still archived, idle, at `last_used_at`
    /// and `activity`, unwatched and without an approval showing, and `cancel` has not fired; decided by the session's own actor.
    async fn delete_if_idle(&self, id: &str, last_used_at: f64, activity: f64, cancel: &CancellationToken) -> Result<IdleDelete, String>;
    /// It owns a worktree with dirty or unmerged work.
    async fn worktree_work(&self, id: &str) -> Result<bool, String>;
    /// Drains durable pending checkpoint-purge handoffs for sessions already physically purged
    /// after an authorized automatic deletion.
    async fn drain_purged_checkpoints(&self, _cancel: &CancellationToken, _idle: Option<&dyn SystemIdle>) {}
    fn log(&self, line: &str);
}

/// The schedule's `idleSeconds`: how long the computer has gone without input.
#[async_trait]
pub trait SystemIdle: Send + Sync {
    /// Seconds since the last input anywhere on the computer; none when unknown, or once `cancel` fires.
    async fn idle_seconds(&self, cancel: &CancellationToken) -> Option<f64>;
}

/// Known to be idle long enough: an unknown idle time is not idle.
fn idle_enough(seconds: Option<f64>) -> bool {
    seconds.is_some_and(|seconds| seconds >= MIN_IDLE_SECONDS)
}

/// `unlessStopped`: `work`'s result, or none as soon as `cancel` fires. Only reads go through it: dropping one changes nothing.
async fn unless_stopped<T>(cancel: &CancellationToken, work: impl std::future::Future<Output = T>) -> Option<T> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => None,
        result = work => Some(result),
    }
}

fn unread_output(session: &Session) -> bool {
    let Some(read) = session.read_message_count else { return false };
    if session.message_count.max(0.0) <= read {
        return false;
    }
    session.incoming_tail.as_ref().is_none_or(|tail| tail.iter().any(|place| *place > read))
}

/// Never touched by either rule: bot chats and rooms, automations and their targets, favorites, and anything running, on screen,
/// holding background shells or a quota resume.
fn permanent_or_busy(session: &Session) -> bool {
    session.favorite
        || session.agent_home
        || session.agent_room
        || session.agent_mode
        || session.automation
        || session.task_run
        || session.working
        || session.visible
        || session.shell_jobs
        || session.scheduled_resume
}

/// What [`judge`] decided: the action, the time it is ordered by (oldest first), and for an archive the sub-agent sessions the
/// judgment read, with the activity stamp of each (the archive holds exactly these).
#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    pub action: Action,
    pub at: f64,
    pub children: Vec<(String, f64)>,
}

/// `retentionJudge`: what may happen to `session` now, or none. `listed`: the agent-only rows of the listing the plan is made on;
/// none: the facts outside the session that the judgment reads (the sub-agent sessions) are read now, the final judgment before an
/// action.
pub async fn judge(
    host: &dyn AutoRetentionHost,
    session: &Session,
    now: f64,
    policy: Policy,
    record: &RetentionRecord,
    listed: Option<&AgentRows>,
) -> Result<Option<Verdict>, String> {
    let id = session.id.as_str();
    // Sub-agent sessions follow the runtime's own retention.
    if id.is_empty() || session.agent_session || permanent_or_busy(session) {
        return Ok(None);
    }
    let archive_window = policy.archive_days.max(0) as f64 * DAY_MS;
    let delete_window = policy.delete_days.max(0) as f64 * DAY_MS;
    if session.archived {
        if delete_window == 0.0 {
            return Ok(None);
        }
        let Some(stamp) = session.archived_stamp else { return Ok(None) };
        // An archive from before this feature existed counts from its start.
        let since = stamp.max(record.enabled_at);
        if now - since < delete_window {
            return Ok(None);
        }
        return Ok(Some(Verdict { action: Action::Delete, at: since, children: Vec::new() }));
    }
    if archive_window == 0.0 {
        return Ok(None);
    }
    let activity = session.activity_at;
    if activity <= 0.0 || now - activity < archive_window {
        return Ok(None);
    }
    // Restored from the archive: kept out until it is used again, and from then on it ages from that new activity.
    if record.restored.get(id).is_some_and(|restored| activity <= *restored) {
        return Ok(None);
    }
    if session.awaiting_approval && now - activity < AWAITING_USER_GRACE_MS {
        return Ok(None);
    }
    if unread_output(session) {
        return Ok(None);
    }
    let Some(children) = host.sub_sessions(id, now, archive_window, listed).await? else { return Ok(None) };
    Ok(Some(Verdict { action: Action::Archive, at: activity, children }))
}

/// Candidates, oldest first and uncapped (the pass caps them).
#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    pub archive: Vec<String>,
    pub delete: Vec<String>,
}

/// `planSessionRetention` over `listing`. A session whose judgment cannot be read is logged and left out of this plan: it keeps
/// none of the others waiting.
pub async fn plan(host: &dyn AutoRetentionHost, listing: &Listing, now: f64, policy: Policy, record: &RetentionRecord) -> Plan {
    let (mut archive, mut delete): (AgedSessions, AgedSessions) = (Vec::new(), Vec::new());
    for session in &listing.sessions {
        match judge(host, session, now, policy, record, Some(&listing.agent_rows)).await {
            Ok(Some(Verdict { action: Action::Archive, at, .. })) => archive.push((session.id.clone(), at)),
            Ok(Some(Verdict { action: Action::Delete, at, .. })) => delete.push((session.id.clone(), at)),
            Ok(None) => {}
            Err(error) => host.log(&format!("[mixdog-session] auto-retention failed: judge {}: {error}", session.id)),
        }
    }
    let oldest_first = |mut entries: Vec<(String, f64)>| {
        entries.sort_by(|a, b| a.1.total_cmp(&b.1));
        entries.into_iter().map(|(id, _)| id).collect::<Vec<_>>()
    };
    Plan { archive: oldest_first(archive), delete: oldest_first(delete) }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub archived: Vec<String>,
    pub deleted: Vec<String>,
    /// Due for deletion but kept archived: their worktree holds work.
    pub kept_for_worktree: Vec<String>,
    /// Planned, but no longer eligible when looked at again.
    pub skipped: Vec<String>,
    /// The session's own actor refused the archive or the delete (a subscriber attached, a turn, an approval, new activity, ...):
    /// the session is intact.
    pub refused: Vec<String>,
    /// Acting on them failed; each is logged with its error.
    pub failed: usize,
}

enum Outcome {
    Archived,
    Deleted,
    KeptForWorktree,
    Skipped,
    Refused,
}

async fn act(
    host: &dyn AutoRetentionHost,
    id: &str,
    action: Action,
    now: &(dyn Fn() -> f64 + Send + Sync),
    cancel: &CancellationToken,
    gate: &Arc<AdmissionGate>,
) -> Result<Outcome, String> {
    // A stop abandons the read under way: it admitted nothing.
    macro_rules! read {
        ($work:expr) => {{
            match unless_stopped(cancel, $work).await {
                Some(result) => result?,
                None => return Ok(Outcome::Skipped),
            }
        }};
    }
    let identity = host.identity();
    let admit = Admit { gate: gate.clone(), cancel: cancel.clone(), policy: identity.clone(), judged: identity.current() };
    let Some(policy) = host.policy() else { return Ok(Outcome::Skipped) };
    if action == Action::Archive {
        // Judged afresh with its tree held, and admitted by that judgment ([`judged_whole`]).
        return Ok(match host.archive_tree(id, now(), policy, admit).await? {
            TreeOutcome::Archived(_) => Outcome::Archived,
            // Stopped, the policy it was judged under is gone, or no longer due: nothing was admitted.
            TreeOutcome::Refused(reason) if ["stopped", "policy", MISSING, NOT_DUE].contains(&reason.as_str()) => Outcome::Skipped,
            TreeOutcome::Refused(_) => Outcome::Refused,
            TreeOutcome::Failed(error) => return Err(error),
        });
    }
    let record = read!(host.record());
    let Some(fresh) = read!(host.session(id)) else { return Ok(Outcome::Skipped) };
    if read!(judge(host, &fresh, now(), policy, &record, None)).filter(|verdict| verdict.action == action).is_none() {
        return Ok(Outcome::Skipped);
    }
    if read!(host.worktree_work(id)) {
        return Ok(Outcome::KeptForWorktree);
    }
    // The slow check ran: the session is read again only to see that nothing moved (Node's resident token: its archive stamp,
    // favorite, activity, `updatedAt`, run state and approvals). The judgment made before the check decides, and the delete is
    // asked for at the stamps it read.
    let Some(judged) = read!(host.session(id)) else { return Ok(Outcome::Skipped) };
    if judged != fresh || cancel.is_cancelled() || host.policy() != Some(policy) || identity.current() != admit.judged {
        return Ok(Outcome::Skipped);
    }
    Ok(if host.delete_if_idle(id, fresh.last_used_at, fresh.activity_stamp, cancel).await?.deleted { Outcome::Deleted } else { Outcome::Refused })
}

/// Why a held tree is not archived: its root is gone.
const MISSING: &str = "missing";
/// Why a held tree is not archived: its root is no longer due.
const NOT_DUE: &str = "not-due";

/// The session's whole retention judgment again, from fresh reads with its tree held: still due for an archive, and judged over
/// exactly the sub-agent sessions held (`held`). Why it no longer holds, if it does not.
pub async fn judged_whole(
    host: &dyn AutoRetentionHost,
    id: &str,
    now: f64,
    policy: Policy,
    record: &RetentionRecord,
    held: &[String],
) -> Result<Option<&'static str>, String> {
    let Some(fresh) = host.session(id).await? else { return Ok(Some(MISSING)) };
    let Some(verdict) = judge(host, &fresh, now, policy, record, None).await?.filter(|verdict| verdict.action == Action::Archive) else {
        return Ok(Some(NOT_DUE));
    };
    let mut judged: Vec<&str> = verdict.children.iter().map(|(child, _)| child.as_str()).collect();
    let mut holding: Vec<&str> = held.iter().map(String::as_str).collect();
    judged.sort_unstable();
    holding.sort_unstable();
    // A sub-agent session that joined or left the tree since it was read is a tree nobody judged.
    Ok((judged != holding).then_some("changed"))
}

/// What a pass answers to besides the host (`SessionRetentionControl`).
pub struct Control<'a> {
    /// Asked before each session; not idle (the user is back) ends the pass. None: never asked.
    pub idle: Option<&'a dyn SystemIdle>,
    /// The candidates still to examine in the current sweep, kept across passes. A sweep covers the candidates that existed when it
    /// began; when none are left the next pass begins a new one over the then-current candidates, so a newcomer waits for the next
    /// sweep and a session kept or skipped is not examined again until the sweep's others had their turn.
    pub pending: &'a mut HashSet<String>,
}

/// One pass: examines at most [`PASS_CAP`] of the due sessions still pending in the sweep, archives first (they can be undone),
/// each judged again from a fresh read right before it is acted on. Stops between sessions when the computer is in use again,
/// and as soon as `cancel` fires (shutdown): a read under way is abandoned. A log line with the counts when it archived, deleted
/// or kept a session. None when the policy is invalid or turned off, or the pass was stopped before the plan.
pub async fn run_pass(
    host: &dyn AutoRetentionHost,
    now: &(dyn Fn() -> f64 + Send + Sync),
    cancel: &CancellationToken,
    gate: &Arc<AdmissionGate>,
    control: Control<'_>,
) -> Result<Option<Report>, String> {
    let Control { idle, pending } = control;
    if cancel.is_cancelled() {
        return Ok(None);
    }
    let Some(policy) = host.policy() else { return Ok(None) };
    if policy.archive_days <= 0 && policy.delete_days <= 0 {
        return Ok(None);
    }
    let planned = unless_stopped(cancel, async {
        let record = host.record().await?;
        let listing = host.sessions().await?;
        Ok::<_, String>(plan(host, &listing, now(), policy, &record).await)
    });
    let Some(plan) = planned.await else { return Ok(None) };
    let plan = plan?;
    let candidates: Vec<(String, Action)> =
        plan.archive.into_iter().map(|id| (id, Action::Archive)).chain(plan.delete.into_iter().map(|id| (id, Action::Delete))).collect();
    let queue = sweep_queue(candidates, pending);
    let mut report = Report::default();
    let mut stopped_for_use = false;
    for (id, action) in queue {
        if cancel.is_cancelled() {
            break;
        }
        if let Some(idle) = idle
            && !idle_enough(idle.idle_seconds(cancel).await)
        {
            stopped_for_use = true;
            break;
        }
        let outcome = act(host, &id, action, now, cancel, gate).await;
        pending.remove(&id);
        match outcome {
            Ok(Outcome::Archived) => report.archived.push(id),
            Ok(Outcome::Deleted) => report.deleted.push(id),
            Ok(Outcome::KeptForWorktree) => report.kept_for_worktree.push(id),
            Ok(Outcome::Skipped) => report.skipped.push(id),
            Ok(Outcome::Refused) => report.refused.push(id),
            Err(error) => {
                report.failed += 1;
                host.log(&format!("[mixdog-session] auto-retention failed: {} {id}: {error}", if action == Action::Archive { "archive" } else { "delete" }));
            }
        }
    }
    if !cancel.is_cancelled() && !stopped_for_use && host.policy().is_some_and(|current| current.delete_days > 0) {
        host.drain_purged_checkpoints(cancel, idle).await;
    }
    if !report.archived.is_empty() || !report.deleted.is_empty() || !report.kept_for_worktree.is_empty() {
        host.log(&format!(
            "[mixdog-session] auto-retention: archived {}, deleted {}, kept {}, refused {}",
            report.archived.len(),
            report.deleted.len(),
            report.kept_for_worktree.len(),
            report.refused.len(),
        ));
    }
    Ok(Some(report))
}

/// The candidates this pass examines: the due ones still pending in the sweep, at most [`PASS_CAP`]. Pending candidates that are
/// no longer due leave the sweep; an empty sweep begins again over every due candidate.
fn sweep_queue(candidates: Vec<(String, Action)>, pending: &mut HashSet<String>) -> Vec<(String, Action)> {
    {
        let due: HashSet<&str> = candidates.iter().map(|(id, _)| id.as_str()).collect();
        pending.retain(|id| due.contains(id.as_str()));
        if pending.is_empty() {
            pending.extend(due.into_iter().map(str::to_owned));
        }
    }
    candidates.into_iter().filter(|(id, _)| pending.contains(id)).take(PASS_CAP).collect()
}

/// `startSessionRetentionSchedule`: a pass every [`INTERVAL`], the first one an interval after the start, when the tick allows it:
/// past [`START_DELAY`] and the computer known (`idle`) to have gone [`MIN_IDLE_SECONDS`] without input. A tick that falls while a
/// pass is under way is dropped. The sweep's pending candidates are kept from pass to pass. The record is read first (Node did at
/// service start: "recording the start date now dates archives from before this feature"). `cancel` stops a pass between
/// sessions; a delete already begun finishes, an archive admitted before `gate` closed (or `cancel` fired) commits whole and one
/// not yet admitted commits nothing, and the returned task ends after that.
pub fn start(
    host: Arc<dyn AutoRetentionHost>,
    idle: Arc<dyn SystemIdle>,
    now: Arc<dyn Fn() -> f64 + Send + Sync>,
    cancel: CancellationToken,
    gate: Arc<AdmissionGate>,
) -> tokio::task::JoinHandle<()> {
    mixdog_rt::spawn("session.auto-retention", TaskClass::Work, async move {
        let started_at = now();
        // Node's timer is unref'd: it never keeps the process alive.
        let mut ticks = mixdog_rt::time::interval_at_unrefed(mixdog_rt::time::Instant::now() + INTERVAL, INTERVAL);
        ticks.set_missed_tick_behavior(mixdog_rt::time::MissedTickBehavior::Skip);
        match unless_stopped(&cancel, host.record()).await {
            None => return,
            Some(Err(error)) => host.log(&format!("[mixdog-session] Could not read the auto-retention record: {error}")),
            Some(Ok(_)) => {}
        }
        let mut pending = HashSet::new();
        loop {
            tokio::select! {
                () = cancel.cancelled() => return,
                _ = ticks.tick() => {}
            }
            let seconds = idle.idle_seconds(&cancel).await;
            if cancel.is_cancelled() {
                return;
            }
            if now() - started_at < START_DELAY.as_millis() as f64 || !idle_enough(seconds) {
                continue;
            }
            let control = Control { idle: Some(idle.as_ref()), pending: &mut pending };
            let mut pass = std::pin::pin!(run_pass(host.as_ref(), now.as_ref(), &cancel, &gate, control));
            let result = loop {
                tokio::select! {
                    result = &mut pass => break result,
                    // Due while the pass is under way: dropped, so the next pass falls on the interval after it ends.
                    _ = ticks.tick() => {}
                }
            };
            if let Err(error) = result {
                host.log(&format!("[mixdog-session] auto-retention pass failed: {error}"));
            }
        }
    })
}

fn positive(value: Option<&Value>) -> f64 {
    value.and_then(Value::as_f64).filter(|at| at.is_finite() && *at > 0.0).unwrap_or(0.0)
}

/// `positive(lastUsedAt) || positive(updatedAt)`.
fn last_activity(row: &Map<String, Value>) -> f64 {
    let used = positive(row.get("lastUsedAt"));
    if used > 0.0 { used } else { positive(row.get("updatedAt")) }
}

fn text(value: Option<&Value>) -> String {
    mixdog_js::js_trim(value.and_then(Value::as_str).unwrap_or_default()).to_owned()
}

/// `taskAgentSource(row)`'s `from` (`desktop-state.ts`): a task row (`sourceType` `lead`, not an agent's own) a bot made names
/// `agent:<id>@<from>` in `sourceName`.
fn task_from(row: &Map<String, Value>) -> (String, String) {
    let task_row = text(row.get("sourceType")).to_lowercase() == "lead"
        && row.get("owner").and_then(Value::as_str) != Some("agent")
        && row.get("visibility").and_then(Value::as_str) != Some("agent-only");
    let name = text(row.get("sourceName"));
    match (task_row, name.strip_prefix("agent:")) {
        (true, Some(rest)) => {
            let mut parts = rest.split('@');
            (parts.next().unwrap_or_default().to_owned(), parts.next().unwrap_or_default().to_owned())
        }
        _ => (String::new(), String::new()),
    }
}

fn is_agent_session(row: &Map<String, Value>) -> bool {
    text(row.get("visibility")) == "agent-only"
        || (text(row.get("owner")) == "agent" && text(row.get("agent")) != "lead")
        || mixdog_core_base::quota_resume::is_agent_only_session(&Value::Object(row.clone()))
}

/// The pass's host over the session directory, the catalog index, the archive trees and the registered domain services.
pub struct DirectoryAutoRetention {
    directory: Arc<SessionDirectory>,
    store: Arc<SqliteStore>,
    config: Config,
    record: Arc<ConfigArchiveRetention>,
    domains: Arc<Domains>,
    trees: Arc<ArchiveTrees>,
    log: Arc<dyn Fn(&str) + Send + Sync>,
    /// Moved inside the config's install of every document that changed the policy ([`PolicyIdentity`]).
    identity: Arc<PolicyIdentity>,
    _adoption: mixdog_core_config::config::AdoptionGuard,
    /// Serializes checkpoint-purge handoff drains so overlapping calls never double-deliver an ID.
    checkpoint_drain_lock: tokio::sync::Mutex<()>,
    /// Itself: an archive runs as a task this host owns to its end.
    me: std::sync::Weak<Self>,
}

type InFlight = (Vec<ThreadId>, Vec<String>);

/// Automatic checkpoint cleanup is active only when the saved retention policy is valid with
/// automatic deletion enabled (`auto_delete_days > 0`) and `session_auto_delete_checkpoints` is on.
fn checkpoint_cleanup_active(config: &Config) -> bool {
    config.session_retention().is_some_and(|policy| policy.auto_delete_days > 0) && config.session_auto_delete_checkpoints()
}

impl DirectoryAutoRetention {
    fn can_drain_checkpoints(&self, cancel: &CancellationToken) -> bool {
        !cancel.is_cancelled() && checkpoint_cleanup_active(&self.config) && !self.store.owes_projection()
    }

    async fn run_checkpoint_io<L, R, F>(&self, lane: L, cancel: Option<&CancellationToken>, what: &str, job: F) -> Option<R>
    where
        L: mixdog_rt::LaneToken,
        R: Send + 'static,
        F: FnOnce(&mixdog_rt::InLane<L>) -> Result<R, mixdog_store::fsio::IoError> + Send + 'static,
    {
        let never = CancellationToken::new();
        let result = match cancel {
            Some(token) => unless_stopped(token, mixdog_core_base::support::on_lane_wait(lane, token, job)).await?,
            None => mixdog_core_base::support::on_lane_wait(lane, &never, job).await,
        };
        match result {
            Ok(Ok(value)) => Some(value),
            Ok(Err(error)) => {
                self.log(&format!("[mixdog-session] auto-retention failed: {what}: {error}"));
                None
            }
            Err(error) => {
                self.log(&format!("[mixdog-session] auto-retention failed: {what}: {error:?}"));
                None
            }
        }
    }

    pub fn new(
        directory: Arc<SessionDirectory>,
        store: Arc<SqliteStore>,
        config: Config,
        record: Arc<ConfigArchiveRetention>,
        domains: Arc<Domains>,
        trees: Arc<ArchiveTrees>,
        log: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Arc<Self> {
        let identity = Arc::new(PolicyIdentity::default());
        let adoption = {
            let (identity, watched, seen) = (identity.clone(), config.clone(), Mutex::new(config.session_retention()));
            // Inside every install of a document, before its write is acknowledged: a changed policy voids every archive
            // prepared under the one before, off and on again with the same values included (two installs, two moves).
            config.on_adoption(move || {
                let now = watched.session_retention();
                let mut last = seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if *last != now {
                    *last = now;
                    identity.moved();
                }
            })
        };
        Arc::new_cyclic(|me| Self {
            directory,
            store,
            config,
            record,
            domains,
            trees,
            log,
            identity,
            _adoption: adoption,
            checkpoint_drain_lock: tokio::sync::Mutex::new(()),
            me: me.clone(),
        })
    }

    /// The threads among `ids` that are not loaded now: what a read loads for itself, and so lets go of afterwards.
    fn unloaded(&self, ids: &[String]) -> Vec<ThreadId> {
        ids.iter().map(|id| ThreadId::from(id.as_str())).filter(|id| self.directory.handle(id).is_none()).collect()
    }

    /// Lets go of what a read loaded (a read opens the session; a thousand of them must not stay resident until their idle
    /// deadline), each release acknowledged by the thread's actor before the next step. A thread that is watched, working or busy
    /// by now stays: the unload is the idle deadline's decision.
    async fn release(&self, loaded: Vec<ThreadId>) {
        for id in loaded {
            self.directory.release(&id).await;
        }
    }

    /// The agent-only rows as the index holds them now, with the sessions this process created joined before the rows are read.
    async fn read_agent_rows(&self) -> Result<AgentRows, String> {
        let mut adjacency = Adjacency::default();
        self.directory.join_created(&mut adjacency);
        let rows = self.store.agent_only_sessions().await.map_err(|error| error.to_string())?;
        let rows: Vec<(String, Map<String, Value>)> = rows
            .iter()
            .filter_map(|row| match serde_json::from_str::<Value>(row).ok()? {
                Value::Object(map) => Some((text(map.get("id")), map)),
                _ => None,
            })
            .filter(|(id, _)| !id.is_empty())
            .collect();
        adjacency.rows(&rows);
        Ok(AgentRows { rows, adjacency, stamps: HashMap::new() })
    }

    /// `working`: the session's own turn, or an agent's working for it (`inFlightSessionActivity`).
    fn working(flight: &InFlight, id: &str) -> bool {
        flight.0.iter().any(|working| working.as_str() == id) || flight.1.iter().any(|owner| owner == id)
    }

    fn awaiting_approval(&self, id: &str) -> bool {
        self.directory.handle(&ThreadId::from(id)).is_some_and(|handle| handle.cell.shown_approval.load().as_ref().is_some())
    }

    /// The archive stamp of each of `rows` that is archived, and of each archived one of the agent-only rows `agents`, read in one
    /// listing of their `archivedAt` (from the index, the live header of a loaded one) and resolved by the archive authority (Node
    /// read them all from its one archive map). None for a row not archived, one whose header could not be read (nothing is done
    /// on a guess), or whose state is not trusted.
    async fn stamps(&self, rows: &[LeadRow], agents: &[(String, Map<String, Value>)]) -> (Vec<Option<f64>>, HashMap<String, f64>) {
        let leads = rows.iter().filter(|listed| listed.archived).map(|listed| text(listed.row.get("id")));
        let ids: Vec<String> = leads.chain(agents.iter().map(|(id, _)| id.clone())).collect();
        let asked: Vec<ThreadId> = ids.iter().map(|id| ThreadId::from(id.as_str())).collect();
        let headers = self.directory.listed_fields_of(&asked, &["archivedAt"]).await;
        let stamps: HashMap<String, f64> = ids
            .into_iter()
            .zip(headers)
            .filter_map(|(id, header)| {
                let state = self.directory.archive_state(&id, &header?);
                let stamp = state.trusted().then_some(state.archived_at).flatten()?;
                Some((id, stamp))
            })
            .collect();
        let leads = rows.iter().map(|listed| if listed.archived { stamps.get(&text(listed.row.get("id"))).copied() } else { None }).collect();
        (leads, stamps)
    }

    /// A sub-agent session's archive stamp, as [`Self::stamps`] reads it; `Err` when its header could not be read.
    async fn archived_stamp(&self, id: &str) -> Result<Option<f64>, String> {
        let header = self.directory.try_listed_fields_of(&[ThreadId::from(id)], &["archivedAt"]).await.map_err(|error| format!("{error:?}"))?.pop().flatten();
        Ok(header.map(|header| self.directory.archive_state(id, &header)).filter(|state| state.trusted()).and_then(|state| state.archived_at))
    }

    fn facts(&self, listed: &LeadRow, flight: &InFlight, archived_stamp: Option<f64>) -> Session {
        let row = &listed.row;
        let id = text(row.get("id"));
        let activity_at = last_activity(row);
        let (task_agent, from) = task_from(row);
        let kind = text(row.get("sourceType")).to_lowercase();
        let cursor = settle_read_cursor(row.get("readState").and_then(Value::as_object), row.get("compactCount"), row.get("messageCount"));
        // `cleanIncomingTail`: whole places, at most the last hundred.
        let incoming_tail = row.get("incomingTail").and_then(Value::as_array).map(|tail| {
            let places: Vec<f64> = tail.iter().filter_map(|place| place.as_i64().filter(|place| *place > 0)).map(|place| place as f64).collect();
            places[places.len().saturating_sub(100)..].to_vec()
        });
        Session {
            favorite: positive(row.get("favoriteAt")) > 0.0,
            agent_home: !mixdog_store::agent_mode::agent_id_of_home_session(&id).is_empty(),
            agent_room: mixdog_core_base::rooms::ids::is_room_thread_session_id(&id),
            agent_mode: row.get("sessionMode").and_then(Value::as_str) == Some("agent"),
            automation: kind == "schedule" || kind == "webhook",
            task_run: !task_agent.is_empty() && from == "run",
            agent_session: is_agent_session(row),
            working: Self::working(flight, &id),
            awaiting_approval: self.awaiting_approval(&id),
            visible: self.directory.handle(&ThreadId::from(id.as_str())).is_some_and(|handle| handle.cell.attached() > 0),
            scheduled_resume: self.directory.deps().quota.goals.entry(&id).is_some(),
            shell_jobs: holds_shell_jobs(self.directory.deps().shell_strips.as_ref(), &id),
            // The index's flag, resolved through the archive authority by the listing.
            archived: listed.archived,
            archived_stamp,
            activity_at,
            updated_at: positive(row.get("updatedAt")),
            message_count: row.get("messageCount").and_then(Value::as_f64).filter(|n| n.is_finite()).unwrap_or(0.0),
            read_message_count: cursor.map(|cursor| cursor.get("messageCount").and_then(Value::as_f64).unwrap_or(0.0)),
            incoming_tail,
            last_used_at: positive(row.get("lastUsedAt")),
            activity_stamp: super::sub_agent_retention::activity_at(row),
            id,
        }
    }

    async fn call(&self, method: &'static str, params: Value) -> Result<Value, String> {
        let service = self.domains.get(method).ok_or_else(|| format!("{method} is not served"))?;
        let op = OpId::from(uuid::Uuid::now_v7().to_string());
        let request = CoreRequest { method: Method(method), params, op: Some(op), ctx: CallContext::internal(CALLER) };
        match service.call(request).await.map_err(|error| format!("{error:?}"))? {
            Reply::Value(value) => Ok(value),
            _ => Err(format!("{method} answered no value")),
        }
    }

    /// The archive of one tree, owned by this host's task: prepared, judged again with every member held and the record read
    /// after the hold (its exemptions as the held entries state them), committed, and what it opened released.
    async fn archive_held(&self, id: &str, now: f64, policy: Policy, admit: &Admit) -> Result<TreeOutcome, String> {
        let mut prep = self.trees.prepare(id, admit).await;
        let mut failure = None;
        if let Some(held) = prep.children() {
            // A stop abandons the judgment's reads: what is held is let go of, nothing committed.
            let judged = unless_stopped(&admit.cancel, async {
                let record = self.record().await?;
                judged_whole(self, id, now, policy, &prep.judged_record(record), &held).await
            })
            .await;
            match judged.unwrap_or(Ok(Some("stopped"))) {
                Ok(None) => {}
                Ok(Some(reason)) => prep.refuse(reason),
                Err(error) => {
                    prep.refuse("unread");
                    failure = Some(error);
                }
            }
        }
        let outcome = self.trees.commit(prep, admit).await;
        match failure {
            Some(error) => Err(error),
            None => Ok(outcome),
        }
    }
}

/// The session holds background shells of its own: the shell runtime's count of them (Node's `jobs.count > 0`), not the held
/// shells of closed sessions that its folder sees, which its job list also shows.
pub fn holds_shell_jobs(strips: &dyn super::shell_jobs::ShellStrips, id: &str) -> bool {
    strips.strip(&ThreadId::from(id)).and_then(|strip| strip.get("count")?.as_u64()).is_some_and(|count| count > 0)
}

#[async_trait]
impl AutoRetentionHost for DirectoryAutoRetention {
    fn policy(&self) -> Option<Policy> {
        self.config.session_retention().map(|policy| Policy { archive_days: policy.auto_archive_days, delete_days: policy.auto_delete_days })
    }

    fn identity(&self) -> Arc<PolicyIdentity> {
        self.identity.clone()
    }

    /// `sessionRetention.load()`, with the restores the archive authority recorded since: a restore there is the session's
    /// exemption, an archive there ends the one an earlier version recorded.
    async fn record(&self) -> Result<RetentionRecord, String> {
        let mut record = self.record.load().await?;
        for (id, entry) in self.directory.deps().archive.snapshot().entries() {
            match entry {
                mixdog_store::archive_state::ArchiveEntry::Restored(at) => record.restored.insert(id.clone(), at),
                mixdog_store::archive_state::ArchiveEntry::Archived(_) => record.restored.remove(id),
            };
        }
        Ok(record)
    }

    async fn sessions(&self) -> Result<Listing, String> {
        let mut agent_rows = self.read_agent_rows().await?;
        let flight = self.directory.in_flight();
        let mut listed = Vec::new();
        let mut after = None;
        loop {
            let page = self.store.lead_page(after, LeadFilter::default(), PAGE).await.map_err(|error| error.to_string())?;
            let cursor = page.rows.last().filter(|_| page.more).map(|last| encode_catalog_cursor(&last.row));
            listed.extend(page.rows);
            let Some(encoded) = cursor else { break };
            after = decode_catalog_cursor(Some(encoded.as_str())).map_err(|error| error.to_string())?;
        }
        let (stamps, archived) = self.stamps(&listed, &agent_rows.rows).await;
        agent_rows.stamps = archived;
        let sessions = listed.iter().zip(stamps).map(|(listed, stamp)| self.facts(listed, &flight, stamp)).collect();
        Ok(Listing { sessions, agent_rows })
    }

    async fn session(&self, id: &str) -> Result<Option<Session>, String> {
        let Some(listed) = self.store.lead_row(id).await.map_err(|error| error.to_string())? else { return Ok(None) };
        let stamp = self.stamps(std::slice::from_ref(&listed), &[]).await.0.pop().flatten();
        Ok(Some(self.facts(&listed, &self.directory.in_flight(), stamp)))
    }

    async fn sub_sessions(&self, id: &str, now: f64, window_ms: f64, listed: Option<&AgentRows>) -> Result<Option<Vec<(String, f64)>>, String> {
        let fresh;
        let (listed, planned) = match listed {
            Some(listed) => (listed, true),
            None => {
                fresh = self.read_agent_rows().await?;
                (&fresh, false)
            }
        };
        let by_id: HashMap<&str, &Map<String, Value>> = listed.rows.iter().map(|(row_id, row)| (row_id.as_str(), row)).collect();
        let flight = self.directory.in_flight();
        let mut members = Vec::new();
        for child in listed.adjacency.descendants(id) {
            let Some(row) = by_id.get(child.as_str()) else { continue };
            if Self::working(&flight, &child) || self.awaiting_approval(&child) {
                return Ok(None);
            }
            let activity = last_activity(row);
            if activity > now - window_ms {
                // The plan reads the stamp the listing read; the judgment before an action reads it now.
                let archived = if planned { listed.stamps.contains_key(&child) } else { self.archived_stamp(&child).await?.is_some() };
                if !archived {
                    return Ok(None);
                }
            }
            members.push((child, super::sub_agent_retention::activity_at(row)));
        }
        Ok(Some(members))
    }

    async fn archive_tree(&self, id: &str, now: f64, policy: Policy, admit: Admit) -> Result<TreeOutcome, String> {
        let me = self.me.upgrade().ok_or("the retention host is gone")?;
        let id = id.to_owned();
        // Owned to its end: a caller that goes away leaves no hold and nothing it opened behind.
        let task = mixdog_rt::spawn("session.archive-tree", TaskClass::Work, async move { me.archive_held(&id, now, policy, &admit).await });
        task.await.map_err(|error| error.to_string())?
    }

    async fn delete_if_idle(&self, id: &str, last_used_at: f64, activity: f64, cancel: &CancellationToken) -> Result<IdleDelete, String> {
        let expected = json!({ "lastUsedAt": last_used_at, "activity": activity });
        let config = self.config.clone();
        let identity = self.identity.clone();
        let judged_identity = identity.current();
        let cancel_auth = cancel.clone();
        let authorize_checkpoints = move || !cancel_auth.is_cancelled() && identity.current() == judged_identity && checkpoint_cleanup_active(&config);
        let loaded = self.unloaded(&[id.to_owned()]);
        let answer = self.directory.delete_auto_retained_if_idle(id, &expected, cancel, &authorize_checkpoints).await;
        // A refused delete leaves the session as it was, loaded by the check or not: it goes back to where it was.
        self.release(loaded).await;
        let answer = answer.map_err(|error| format!("{error:?}"))?;
        Ok(IdleDelete { deleted: answer.get("deleted") == Some(&Value::Bool(true)), reason: answer.get("reason").and_then(Value::as_str).map(str::to_owned) })
    }

    async fn drain_purged_checkpoints(&self, cancel: &CancellationToken, idle: Option<&dyn SystemIdle>) {
        if !self.can_drain_checkpoints(cancel) {
            return;
        }
        let Some(_drain_guard) = unless_stopped(cancel, self.checkpoint_drain_lock.lock()).await else {
            return;
        };
        if !self.can_drain_checkpoints(cancel) {
            return;
        }
        match unless_stopped(cancel, self.store.has_auto_delete_checkpoint_intents()).await {
            None => return,
            Some(Ok(true)) => {
                if !self.can_drain_checkpoints(cancel) {
                    return;
                }
                if let Err(error) = self.directory.deps().store.purge_deleted().await {
                    self.log(&format!("[mixdog-session] auto-retention failed: purge deleted sessions for checkpoints: {error:?}"));
                }
            }
            Some(Ok(false)) => {}
            Some(Err(error)) => {
                self.log(&format!("[mixdog-session] auto-retention failed: check checkpoint purge intents: {error}"));
            }
        }
        if !self.can_drain_checkpoints(cancel) {
            return;
        }
        let data = self.store.data_dir().to_path_buf();
        let Some(pending) = self
            .run_checkpoint_io(self.directory.deps().lanes.io, Some(cancel), "list checkpoint purges", move |lane| {
                mixdog_store::checkpoint_purges::list_pending(lane, &data)
            })
            .await
        else {
            return;
        };
        for id in pending {
            if !self.can_drain_checkpoints(cancel) {
                break;
            }
            if let Some(idle) = idle
                && (!idle_enough(idle.idle_seconds(cancel).await) || !self.can_drain_checkpoints(cancel))
            {
                break;
            }
            if self.directory.handle(&ThreadId::from(id.as_str())).is_some() {
                continue;
            }
            match unless_stopped(cancel, self.store.is_purged_and_unreferenced(&id)).await {
                None => break,
                Some(Ok(true)) => {}
                Some(Ok(false)) => continue,
                Some(Err(error)) => {
                    self.log(&format!("[mixdog-session] auto-retention failed: verify purged index row {id}: {error}"));
                    continue;
                }
            }
            let data = self.store.data_dir().to_path_buf();
            let check_id = id.clone();
            let absent = self
                .run_checkpoint_io(self.directory.deps().lanes.io, Some(cancel), &format!("verify purged session dir {id}"), move |lane| {
                    mixdog_store::checkpoint_purges::session_dir_absent(lane, &data, &check_id)
                })
                .await;
            if absent != Some(true) {
                if cancel.is_cancelled() {
                    break;
                }
                continue;
            }
            if !self.can_drain_checkpoints(cancel) {
                break;
            }
            if self.directory.handle(&ThreadId::from(id.as_str())).is_some() {
                continue;
            }
            match self.directory.deps().turn_review.purge_session_checkpoints(&id).await {
                Ok(()) => {
                    let data = self.store.data_dir().to_path_buf();
                    let ack_id = id.clone();
                    let _ = self
                        .run_checkpoint_io(self.directory.deps().lanes.durability, None, &format!("acknowledge checkpoint purge {id}"), move |lane| {
                            mixdog_store::checkpoint_purges::acknowledge(lane, &data, &ack_id)
                        })
                        .await;
                }
                Err(error) => {
                    self.log(&format!("[mixdog-session] auto-retention failed: purge checkpoints {id}: {error}"));
                }
            }
        }
    }

    async fn worktree_work(&self, id: &str) -> Result<bool, String> {
        let loaded = self.unloaded(&[id.to_owned()]);
        let work = self.call("thread/getSessionWorktreeWork", json!({ "input": { "sessionIds": [id] } })).await;
        self.release(loaded).await;
        let work = work?;
        let ids = work.get("sessionIds").and_then(Value::as_array).ok_or("Worktree work check returned no result.")?;
        Ok(ids.iter().any(|held| held.as_str() == Some(id)))
    }

    fn log(&self, line: &str) {
        (self.log)(line);
    }
}

#[cfg(test)]
#[path = "auto_retention_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "auto_retention_checkpoint_tests.rs"]
mod checkpoint_tests;

/// Sessions with the time each was last active.
type AgedSessions = Vec<(String, f64)>;

/// The agent-only rows of a listing, by session id, and their parent/owner adjacency with the sessions this process created
/// that the rows may not hold yet, whose links were taken before the rows were read ([`SessionDirectory::join_created`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentRows {
    pub rows: Vec<(String, Map<String, Value>)>,
    pub adjacency: Adjacency,
    /// The archive stamp of each archived session of the listing these rows were read with, as [`Session::archived_stamp`] reads
    /// it: what the plan reads of a sub-agent session's archive. Empty for rows read afresh.
    pub stamps: HashMap<String, f64>,
}
