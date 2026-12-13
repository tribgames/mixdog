//! The idle sweep of `agent cleanup`: the plan of which idle trees and leftover sessions go, and its application
//! (closes, releases, hides), reported member by member.

use super::*;

/// The collaborators of [`cleanup_idle`], owned: a close it accepted goes on after its caller stops waiting.
#[derive(Clone)]
pub struct CleanupParts {
    pub registry: Arc<dyn Registry>,
    pub sessions: Arc<dyn Sessions>,
    pub tasks: Arc<dyn Tasks>,
}

/// What [`cleanup_idle`] did.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct CleanupReport {
    pub agents_closed: u64,
    pub gone_rows_cleared: u64,
    /// The tags the cleanup itself unbound: of the rows it cleared and the trees it closed.
    pub tags_removed: u64,
    pub leftovers_hidden: usize,
    pub not_closed: Vec<Value>,
    pub not_hidden: Vec<Value>,
    /// The scope's worker rows a list shows, as the cleanup ends.
    pub workers: usize,
    /// The scope's jobs, as the cleanup ends.
    pub tasks: usize,
    /// The cancellation stopped it before every planned close was begun.
    pub cancelled: bool,
}

/// An open idle worker the plan closes with the agents below it: `members` descendants first and the root last, each
/// member in one tree of the whole cleanup.
struct Tree {
    row: TagRecord,
    lead: bool,
    members: Vec<Member>,
}

struct Member {
    id: String,
    /// The turn the plan judged idle.
    turn: Option<TurnMark>,
}

/// The one reading a cleanup decides from.
struct CleanupPlan {
    scope: Scope,
    gone: Vec<TagRecord>,
    trees: Vec<Tree>,
    open: Vec<OpenSession>,
    jobs: Vec<TaskFacts>,
    scoped_jobs: Vec<TaskFacts>,
}

async fn plan_cleanup(parts: &CleanupParts, scope: &Scope, topology: Topology) -> CleanupPlan {
    let CleanupParts { registry, sessions, tasks } = parts;
    let Topology { children, present, leads, open } = topology;
    let mut plan =
        CleanupPlan { scope: scope.clone(), gone: Vec::new(), trees: Vec::new(), open, jobs: tasks.list(&Scope::default()), scoped_jobs: tasks.list(scope) };
    let mut visited = HashSet::new();
    for row in registry.read_worker_rows(scope).unwrap_or_default() {
        let id = clean_str(&row.session_id);
        if id.is_empty() {
            continue;
        }
        // A row of any status whose session was deleted is only a leftover. A listed session is there.
        if !present.contains(&id) && sessions.session_gone(&id).await {
            plan.gone.push(row);
            continue;
        }
        if !is_open_idle(&row.status, &row.stage) || visited.contains(&id) {
            continue;
        }
        let mut members = Vec::new();
        visit_descendants_first(&|current| children.get(current).cloned().unwrap_or_default(), &id, &mut visited, &mut members);
        // A tree whose every session its owner closed, with no turn started on any since, is closed already: a scan
        // indexed it again so a send reaches it.
        if members.iter().all(|member| registry.is_released(member)) {
            continue;
        }
        let members = members.into_iter().map(|id| Member { turn: registry.turn_mark(&id), id }).collect();
        plan.trees.push(Tree { lead: leads.contains(&id), row, members });
    }
    plan
}

/// `agent cleanup`'s closes (`close-flow.mjs`), over one plan read from `topology` (the listing of the agent sessions
/// the caller's refresh made, [`Registry::refresh_topology`]): the rows whose session was deleted are dropped, and each
/// open idle worker whose last result was delivered is closed with the agents below it, as `agent close` closes it;
/// then the idle sessions of the scope no row points to are hidden.
///
/// The plan is applied on a task of its own: a member whose close began is closed, released and hidden whether or not
/// the caller still waits. `cancel` is read before each member's close; once it is cancelled no other close begins.
/// Each tree is read again before its close: one that is no longer owned, open and idle, whose member is running or at
/// another turn than the plan judged idle, or that holds an unread result, is left alone, and each member's stamp lands
/// only at that turn. The agent-status signals of the planned sessions are announced once, at its end.
pub async fn cleanup_idle(
    parts: CleanupParts,
    scope: &Scope,
    (topology, recovered): (Topology, Recovered),
    cancel: CancellationToken,
) -> Result<CleanupReport, String> {
    cleanup_idle_with_isolation(parts, None, scope, (topology, recovered), cancel).await
}

pub async fn cleanup_idle_with_isolation(
    parts: CleanupParts,
    isolation: Option<Arc<dyn IsolationPort>>,
    scope: &Scope,
    (topology, recovered): (Topology, Recovered),
    cancel: CancellationToken,
) -> Result<CleanupReport, String> {
    let scope = scope.clone();
    // The task owns what the scan recovered from before the plan is read: a caller that stops waiting leaves one announcement.
    let cleanup = async move {
        let plan = plan_cleanup(&parts, &scope, topology).await;
        apply_cleanup(parts, isolation, plan, recovered, cancel).await
    };
    mixdog_rt::spawn("agent-cleanup", mixdog_rt::TaskClass::Work, cleanup).await.map_err(|error| format!("agent cleanup: {error}"))
}

async fn apply_cleanup(
    parts: CleanupParts,
    isolation: Option<Arc<dyn IsolationPort>>,
    plan: CleanupPlan,
    recovered: Recovered,
    cancel: CancellationToken,
) -> CleanupReport {
    let CleanupParts { registry, sessions, tasks } = &parts;
    let Recovered { sessions: scanned, holds: scan_holds } = recovered;
    let held: Vec<String> = scanned
        .into_iter()
        .chain(plan.gone.iter().map(|row| clean_str(&row.session_id)))
        .chain(plan.trees.iter().flat_map(|tree| tree.members.iter().map(|m| m.id.clone())))
        .collect();
    let hold = sessions.hold_publication(&held);
    // What the refresh's scan wrote is owed to this hold from here.
    drop(scan_holds);
    let mut report = CleanupReport::default();
    let mut removed = HashSet::new();
    // What an earlier cleanup released and could not store is stored first, as the operation it was, and hidden now
    // that it is: its hide waited for this receipt.
    let recovered = receipts(registry.recover_releases(&plan.scope)).await;
    for (member, reason) in recovered.unstored {
        report.not_closed.push(release_not_stored("", &member, &reason));
    }
    for failed in sessions.hide_sessions(&recovered.hides).await {
        report.not_hidden.push(json!({ "tag": Value::Null, "sessionId": failed.session_id, "reason": failed.reason }));
    }
    for row in &plan.gone {
        if cancel.is_cancelled() {
            report.cancelled = true;
            break;
        }
        let id = clean_str(&row.session_id);
        cancel_planned_jobs(&**tasks, &plan.scoped_jobs, &id, &id);
        // The tag goes only while it is this row's: it may have been bound to another session since the plan.
        let tag = clean_str(&row.tag);
        let own_tag = registry.tag_session(&tag).as_deref() == Some(id.as_str());
        report.tags_removed += u64::from(own_tag);
        registry.forget_terminal_session(Some(&tag), &id);
        tasks.forget_lost(&id, if own_tag { &tag } else { "" }, tag_owner(&row.owner, &plan.scope));
        cleanup_isolated_sessions(isolation.as_deref(), std::slice::from_ref(&id)).await;
        removed.insert(id);
        report.gone_rows_cleared += 1;
    }
    for tree in &plan.trees {
        if report.cancelled || cancel.is_cancelled() {
            report.cancelled = true;
            break;
        }
        close_tree(&parts, isolation.as_deref(), &plan, tree, &cancel, &mut report, &mut removed).await;
    }
    if !report.cancelled {
        let (hidden, failed) = hide_leftovers(&parts, &plan, &removed).await;
        report.leftovers_hidden = hidden;
        for failed in failed {
            report.not_hidden.push(json!({ "tag": Value::Null, "sessionId": failed.session_id, "reason": failed.reason }));
        }
    }
    sessions.publish_held(hold).await;
    // Counted once the cleanup's writes landed: what the scope lists as the reply is made.
    report.tasks = tasks.list(&plan.scope).len();
    report.workers = registry
        .read_worker_rows(&plan.scope)
        .unwrap_or_default()
        .iter()
        .filter(|row| !clean_str(&row.tag).is_empty() && !registry.is_released(&clean_str(&row.session_id)))
        .count();
    report
}

fn tag_or_null(tag: &str) -> Value {
    if tag.is_empty() { Value::Null } else { Value::String(tag.to_owned()) }
}

/// The planned jobs bound to `session_id` or `target`, cancelled before the session closes.
fn cancel_planned_jobs(tasks: &dyn Tasks, jobs: &[TaskFacts], session_id: &str, target: &str) {
    for job in jobs.iter().filter(|job| job.session_id.as_deref() == Some(session_id) || job.tag.as_deref() == Some(target)) {
        tasks.cancel(&job.task_id, CLOSE_REASON);
    }
}

/// The `notClosed` entry of a member whose release is not stored: the session a later cleanup recovers.
fn release_not_stored(tag: &str, session_id: &str, reason: &str) -> Value {
    json!({ "tag": tag_or_null(tag), "sessionId": session_id, "reason": format!("agent close: the release of \"{session_id}\" was not stored: {reason}") })
}

/// One tree of the plan, closed as [`close_resolved`] closes it once it is read again: each member under the tree's
/// admission guard and only at the turn the plan judged idle; its jobs (and the root's statusline route) go once its
/// stamp landed. A tree stopped partway (a cancellation, a member that moved on, a failure) leaves its stamped members
/// closed, released and hidden, and the rest as they were.
async fn close_tree(
    parts: &CleanupParts,
    isolation: Option<&dyn IsolationPort>,
    plan: &CleanupPlan,
    tree: &Tree,
    cancel: &CancellationToken,
    report: &mut CleanupReport,
    removed: &mut HashSet<String>,
) {
    let CleanupParts { registry, sessions, tasks } = parts;
    let root = clean_str(&tree.row.session_id);
    let ids: Vec<String> = tree.members.iter().map(|member| member.id.clone()).collect();
    let Some(row) = registry.worker_row(&root) else { return };
    if !is_open_idle(&row.status, &row.stage) || !plan.scope.owns(&row.owner) {
        return;
    }
    for member in &tree.members {
        if sessions.turn_in_flight(&member.id) || registry.turn_mark(&member.id) != member.turn {
            return;
        }
        let current = if member.id == root { Some(row.clone()) } else { registry.worker_row(&member.id) };
        if current.is_some_and(|current| !result_delivered(&**tasks, &current, &plan.scope)) {
            return;
        }
    }
    let not_closed = |reason: String| json!({ "tag": tag_or_null(&row.tag), "sessionId": root, "reason": reason });
    if tree.lead {
        report.not_closed.push(not_closed(format!("agent close: target \"{root}\" is a Lead session")));
        return;
    }
    // No turn is admitted in the tree from here.
    let _cancelling = sessions.begin_cancellation(&ids);
    let tag = registry.tag_for_session(&root).await;
    // Each member's own outcome, under its own id: none stands in for another's.
    let of_member =
        |member: &str, reason: String| json!({ "tag": tag_or_null(if member == root { &row.tag } else { "" }), "sessionId": member, "reason": reason });
    let another_turn = |member: &str| format!("agent close: \"{member}\" started another turn during the cleanup");
    let (mut closed, mut stamped, mut failed, mut moved) = (false, Vec::new(), false, None);
    for member in &tree.members {
        if cancel.is_cancelled() {
            report.cancelled = true;
            break;
        }
        let fence = MemberClose { turn: member.turn.clone(), stamped: registry.is_released(&member.id) };
        match sessions.close_member(&member.id, AGENT_CLOSE_REASON, CloseOptions { tombstone: false, owner_close: true }, fence).await {
            // Neither has anything of this close to stop: the member's jobs are its running turn's. A member that
            // moved on before anything was done to it leaves the tree as it was, which is said only when members
            // before it were closed; one stamped and then resumed was not left as it was, and always says so.
            Ok(outcome @ (MemberOutcome::Moved | MemberOutcome::Resumed)) => {
                if outcome == MemberOutcome::Resumed {
                    report.not_closed.push(of_member(&member.id, another_turn(&member.id)));
                } else if !stamped.is_empty() {
                    report.not_closed.push(not_closed(another_turn(&member.id)));
                }
                moved = Some(member.id.clone());
                break;
            }
            Ok(outcome) => {
                if member.id == root {
                    sessions.clear_statusline_route(&root);
                    cancel_planned_jobs(&**tasks, &plan.scoped_jobs, &root, &root);
                }
                tasks.cancel_owned(&member.id, AGENT_CLOSE_REASON);
                for job in plan.jobs.iter().filter(|job| job.session_id.as_deref() == Some(member.id.as_str())) {
                    tasks.cancel(&job.task_id, AGENT_CLOSE_REASON);
                }
                if outcome == MemberOutcome::Closed {
                    closed = true;
                    stamped.push(member.id.clone());
                    let tag = if member.id == root { clean_str(&row.tag) } else { String::new() };
                    tasks.forget_lost(&member.id, &tag, tag_owner(&row.owner, &plan.scope));
                }
            }
            Err(error) => {
                failed = true;
                report.not_closed.push(of_member(&member.id, error));
            }
        }
    }
    let whole = moved.is_none() && !report.cancelled;
    // A tree left as it was (the first member moved on, or the cancellation came first) is no failure; one every
    // member of which was tried and none closed recorded nothing.
    if whole && !failed && !closed {
        report.not_closed.push(not_closed(CLOSE_NOT_RECORDED.to_owned()));
    }
    let complete = whole && !failed && closed;
    // A member a turn started on since its close keeps its row: it is released only at the turn the plan judged idle.
    let at: HashMap<String, Option<TurnMark>> = tree.members.iter().map(|member| (member.id.clone(), member.turn.clone())).collect();
    // A release of the root unbinds its tag only while the tag is still its own.
    let bound = tag.as_deref().is_some_and(|tag| registry.tag_session(tag).as_deref() == Some(root.as_str()));
    let (hides, released, unstored, spared) = if complete {
        let Released { releases, mut spared } = registry.release_closed_at(&plan.scope, tag.as_deref(), &root, &ids[..ids.len() - 1], Some(&at));
        let Receipts { released, hides, unstored } = receipts(releases).await;
        // A planned member the registry answered nothing for has no receipt either: it is spared like the others.
        for id in ids.iter().filter(|id| !released.contains(id)) {
            if !spared.iter().any(|member| member.session_id == *id) {
                spared.push(Spared { session_id: id.clone(), reason: "was not released".to_owned() });
            }
        }
        if released.contains(&root) {
            // The tree counts once, here, when its root qualified, no required member was spared and every required
            // receipt came back stored. The unbind in memory, the hide below and a later recovery of a release that
            // was not stored stand in for none of them: a partial invocation is never counted.
            report.agents_closed += u64::from(unstored.is_empty() && spared.is_empty());
            report.tags_removed += u64::from(bound);
        }
        (hides, released, unstored, spared)
    } else {
        // The root comes last. One that closed gives its tag back as in a whole close: the next scan indexes it again and
        // the cleanup after it reaches the members left open below it. One left open keeps its tag and row.
        let Some((last, rest)) = stamped.split_last() else { return };
        let tag = if *last == root { tag.as_deref() } else { None };
        let Released { releases, spared } = registry.release_closed_at(&plan.scope, tag, last, rest, Some(&at));
        let Receipts { released, hides, unstored } = receipts(releases).await;
        report.tags_removed += u64::from(tag.is_some() && bound && released.contains(&root));
        (hides, released, unstored, spared)
    };
    // Each spared member is its own outcome, under its own id and with its own reason.
    for Spared { session_id, reason } in spared {
        let tag = if session_id == root { row.tag.as_str() } else { "" };
        report.not_closed.push(json!({ "tag": tag_or_null(tag), "sessionId": session_id, "reason": format!("agent close: \"{session_id}\" {reason}") }));
    }
    for (member, reason) in unstored {
        report.not_closed.push(release_not_stored(if member == root { &row.tag } else { "" }, &member, &reason));
    }
    cleanup_isolated_sessions(isolation, &released).await;
    removed.extend(released);
    for failed in sessions.hide_sessions(&hides).await {
        report.not_hidden.push(json!({ "tag": tag_or_null(&row.tag), "sessionId": failed.session_id, "reason": failed.reason }));
    }
}

/// `hideLeftovers`: the idle sessions of the scope's agents that no worker row points to (what earlier closes left open)
/// are hidden, not closed; a session this cleanup closed was hidden with its close. What is read here only picks them:
/// each hide is written only while no turn runs on its session ([`Hide`]), so one taken up since stays listed. Answers
/// how many hides were asked for and did not fail, and the ones that failed.
async fn hide_leftovers(parts: &CleanupParts, plan: &CleanupPlan, closed: &HashSet<String>) -> (usize, Vec<HideFailed>) {
    let CleanupParts { registry, sessions, tasks } = parts;
    let mut pointed: HashSet<String> = registry.read_worker_rows(&Scope::default()).unwrap_or_default().iter().map(|row| clean_str(&row.session_id)).collect();
    pointed.extend(registry.bound_sessions());
    let mut leftovers = Vec::new();
    for session in &plan.open {
        let (id, tag, status) = (clean_str(&session.id), clean_str(&session.tag), clean_str(&session.status));
        if id.is_empty() || pointed.contains(&id) || closed.contains(&id) {
            continue;
        }
        if tag.is_empty() || is_lead_pool_agent(&session.agent) || !plan.scope.owns(&session.owner) {
            continue;
        }
        if !(status.is_empty() || status == "idle") || sessions.turn_in_flight(&id) || sessions.is_hidden(&id).await {
            continue;
        }
        // The row Node builds here names the session and its tag only: the tag's owner is the caller.
        let row = TagRecord { session_id: id.clone(), tag, ..TagRecord::default() };
        if result_delivered(&**tasks, &row, &plan.scope) {
            leftovers.push(Hide { session_id: id, released_at: None });
        }
    }
    let failed = sessions.hide_sessions(&leftovers).await;
    (leftovers.len().saturating_sub(failed.len()), failed)
}
