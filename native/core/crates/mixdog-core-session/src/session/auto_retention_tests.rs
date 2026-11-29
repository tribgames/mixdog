//! The auto-retention rule and pass over a host that keeps its sessions in memory.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::*;

const NOW: f64 = 1_800_000_000_000.0;
const POLICY: Policy = Policy { archive_days: 7, delete_days: 30 };

fn days(n: f64) -> f64 {
    n * DAY_MS
}

/// An idle, read session last used `idle` days ago: the one the rule archives.
fn session(id: &str, idle: f64) -> Session {
    Session { id: id.to_owned(), activity_at: NOW - days(idle), last_used_at: NOW - days(idle), message_count: 4.0, ..Session::default() }
}

fn record() -> RetentionRecord {
    RetentionRecord { enabled_at: NOW - days(200.0), restored: HashMap::new() }
}

#[derive(Default)]
struct State {
    sessions: Vec<Session>,
    /// The archive stamps the listing and each fresh read carry, by id.
    stamps: HashMap<String, f64>,
    /// Sessions a fresh read of cannot be made.
    failing: HashSet<String>,
    /// Fresh reads of one session.
    fresh_reads: usize,
    live_sub: HashSet<String>,
    /// Sub-sessions that turn live only by the time the final judgment reads them afresh (a turn completed since the listing).
    live_sub_fresh: HashSet<String>,
    /// The sub-sessions a session has, with the activity stamp of each: one active within the archive window keeps it unless the
    /// sub-session is archived (its stamp in `stamps`).
    children: HashMap<String, Vec<(String, f64)>>,
    /// Archive stamps of sub-sessions read one at a time.
    child_stamp_reads: usize,
    /// What the session's own actor answers an archive with, by id; anything else is archived.
    archive_refusals: HashMap<String, String>,
    /// The archives asked for, with the policy each was judged under.
    trees: Vec<(String, Policy)>,
    identity: Arc<PolicyIdentity>,
    /// While set, the worktree check waits for `wt_gate`.
    wt_hold: bool,
    wt_gate: Arc<tokio::sync::Notify>,
    wt_entered: usize,
    worktree: HashSet<String>,
    /// What the core answers an idle delete with, by id; anything else is deleted.
    refusals: HashMap<String, String>,
    policy: Option<Policy>,
    record: RetentionRecord,
    archived: Vec<String>,
    deleted_asked: Vec<(String, f64)>,
    logs: Vec<String>,
    /// Listings read: one per pass.
    listings: usize,
    /// The agent-only rows the listing reads.
    agent_rows: AgentRows,
    /// Each read of a session's sub-agent sessions: the ids of the listing's rows it read from, none when it read afresh.
    sub_reads: Vec<(String, Option<Vec<String>>)>,
    /// While set, an archive waits for `gate` (a pass held mid-way).
    hold: bool,
    gate: Arc<tokio::sync::Notify>,
    entered: usize,
    active: usize,
    max_active: usize,
}

struct Fake(Mutex<State>);

impl Fake {
    fn with(sessions: Vec<Session>) -> Self {
        Self(Mutex::new(State { sessions, policy: Some(POLICY), record: record(), ..State::default() }))
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    /// The archive of `id` as the session runtime makes it ([`DirectoryAutoRetention::archive_held`]): its tree held, judged again
    /// over `judging`'s fresh reads ([`judged_whole`]), committed unless refused.
    async fn archive(&self, judging: &dyn AutoRetentionHost, id: &str, now: f64, policy: Policy, admit: Admit) -> Result<TreeOutcome, String> {
        let (hold, gate) = {
            let mut state = self.state();
            state.entered += 1;
            state.active += 1;
            state.max_active = state.max_active.max(state.active);
            (state.hold, state.gate.clone())
        };
        if hold {
            gate.notified().await;
        }
        self.state().active -= 1;
        // Admitted as the state writer admits it: a stop, or a policy changed since the judgment, admits nothing.
        if let Some(reason) = admit.refusal() {
            return Ok(TreeOutcome::Refused(reason.to_owned()));
        }
        let held: Vec<String> = self.state().children.get(id).into_iter().flatten().map(|(child, _)| child.clone()).collect();
        let record = self.record().await?;
        if let Some(reason) = judged_whole(judging, id, now, policy, &record, &held).await? {
            return Ok(TreeOutcome::Refused(reason.to_owned()));
        }
        let mut state = self.state();
        if state.policy != Some(policy) {
            return Ok(TreeOutcome::Refused("policy".to_owned()));
        }
        if let Some(reason) = state.archive_refusals.get(id).cloned() {
            return Ok(TreeOutcome::Refused(reason));
        }
        state.trees.push((id.to_owned(), policy));
        state.archived.push(id.to_owned());
        // The archive stamps the session now: it is archived from here on.
        state.stamps.insert(id.to_owned(), NOW);
        if let Some(found) = state.sessions.iter_mut().find(|s| s.id == id) {
            found.archived = true;
        }
        Ok(TreeOutcome::Archived(vec![id.to_owned()]))
    }
}

/// `session` as a read carries it: with the stamp of its archive.
fn as_read(state: &State, session: &Session) -> Session {
    Session { archived_stamp: state.stamps.get(&session.id).copied().filter(|_| session.archived), ..session.clone() }
}

#[async_trait]
impl AutoRetentionHost for Fake {
    fn policy(&self) -> Option<Policy> {
        self.state().policy
    }
    fn identity(&self) -> Arc<PolicyIdentity> {
        self.state().identity.clone()
    }
    async fn record(&self) -> Result<RetentionRecord, String> {
        Ok(self.state().record.clone())
    }
    async fn sessions(&self) -> Result<Listing, String> {
        let mut state = self.state();
        state.listings += 1;
        // The listing reads the archive stamps of its sessions and of their sub-sessions at once, as the session runtime does.
        let mut agent_rows = state.agent_rows.clone();
        agent_rows.stamps =
            state.children.values().flatten().filter_map(|(child, _)| Some((child.clone(), *state.stamps.get(child)?))).collect();
        Ok(Listing { sessions: state.sessions.iter().map(|s| as_read(&state, s)).collect(), agent_rows })
    }
    async fn session(&self, id: &str) -> Result<Option<Session>, String> {
        let mut state = self.state();
        state.fresh_reads += 1;
        if state.failing.contains(id) {
            return Err(format!("{id} cannot be read"));
        }
        Ok(state.sessions.iter().find(|s| s.id == id).map(|s| as_read(&state, s)))
    }
    async fn sub_sessions(&self, id: &str, now: f64, window: f64, listed: Option<&AgentRows>) -> Result<Option<Vec<(String, f64)>>, String> {
        let mut state = self.state();
        state.sub_reads.push((id.to_owned(), listed.map(|listed| listed.rows.iter().map(|(row, _)| row.clone()).collect())));
        if state.live_sub.contains(id) || (listed.is_none() && state.live_sub_fresh.contains(id)) {
            return Ok(None);
        }
        let children = state.children.get(id).cloned().unwrap_or_default();
        for (child, activity) in &children {
            if *activity <= now - window {
                continue;
            }
            // Recently used: kept unless archived, as the listing read it for the plan, read now before an action.
            let archived = match listed {
                Some(listed) => listed.stamps.contains_key(child),
                None => {
                    state.child_stamp_reads += 1;
                    state.stamps.contains_key(child)
                }
            };
            if !archived {
                return Ok(None);
            }
        }
        Ok(Some(children))
    }
    async fn archive_tree(&self, id: &str, now: f64, policy: Policy, admit: Admit) -> Result<TreeOutcome, String> {
        self.archive(self, id, now, policy, admit).await
    }
    async fn delete_if_idle(&self, id: &str, last_used_at: f64, activity: f64, _cancel: &CancellationToken) -> Result<IdleDelete, String> {
        let mut state = self.state();
        state.deleted_asked.push((id.to_owned(), last_used_at));
        if let Some(reason) = state.refusals.get(id).cloned() {
            return Ok(IdleDelete { deleted: false, reason: Some(reason) });
        }
        // The actor's own check: refused unless the session is still at the stamps it is asked with.
        if state.sessions.iter().any(|s| s.id == id && (s.last_used_at != last_used_at || s.activity_stamp != activity)) {
            return Ok(IdleDelete { deleted: false, reason: Some("changed".to_owned()) });
        }
        state.sessions.retain(|s| s.id != id);
        Ok(IdleDelete { deleted: true, reason: None })
    }
    async fn worktree_work(&self, id: &str) -> Result<bool, String> {
        let (hold, gate) = {
            let mut state = self.state();
            state.wt_entered += 1;
            (state.wt_hold, state.wt_gate.clone())
        };
        if hold {
            gate.notified().await;
        }
        Ok(self.state().worktree.contains(id))
    }
    fn log(&self, line: &str) {
        self.state().logs.push(line.to_owned());
    }
}

async fn verdict(s: &Session) -> Option<Action> {
    verdict_with(&Fake::with(vec![]), s, &record(), POLICY).await
}

async fn verdict_with(host: &Fake, s: &Session, record: &RetentionRecord, policy: Policy) -> Option<Action> {
    judge(host, s, NOW, policy, record, Some(&AgentRows::default())).await.unwrap().map(|verdict| verdict.action)
}

/// Agent-only rows of `ids`, linked to nothing.
fn agent_rows(ids: &[&str]) -> AgentRows {
    let rows: Vec<(String, Map<String, Value>)> = ids.iter().map(|id| ((*id).to_owned(), Map::new())).collect();
    AgentRows { adjacency: Adjacency::of(&rows), rows, stamps: HashMap::new() }
}

/// One pass of the sweep `pending`, never asking whether the computer is idle.
async fn pass_over(host: &Fake, pending: &mut HashSet<String>) -> Option<Report> {
    let clock = || NOW;
    run_pass(host, &clock, &CancellationToken::new(), &Arc::default(), Control { idle: None, pending }).await.unwrap()
}

async fn pass(host: &Fake) -> Option<Report> {
    pass_over(host, &mut HashSet::new()).await
}

/// `s000`, `s001`, ...: the sessions of `range`, oldest first.
fn names(range: std::ops::Range<usize>) -> Vec<String> {
    range.map(|n| format!("s{n:03}")).collect()
}

/// Sessions `s000`.. of `count`, each a little newer than the one before, all due for an archive.
fn aged(count: usize) -> Vec<Session> {
    names(0..count).iter().enumerate().map(|(n, id)| session(id, 40.0 - n as f64 * 0.1)).collect()
}

/// The computer's idle time: what `answer` gives the n-th ask (from 0).
struct Idle {
    answer: Box<dyn Fn(usize) -> Option<f64> + Send + Sync>,
    asked: AtomicUsize,
}

impl Idle {
    fn new(answer: impl Fn(usize) -> Option<f64> + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self { answer: Box::new(answer), asked: AtomicUsize::new(0) })
    }
}

#[async_trait]
impl SystemIdle for Idle {
    async fn idle_seconds(&self, _cancel: &CancellationToken) -> Option<f64> {
        (self.answer)(self.asked.fetch_add(1, Ordering::SeqCst))
    }
}

/// Idle 15 minutes, the least that counts (`SESSION_RETENTION_MIN_IDLE_SECONDS`), at every ask.
fn idle_always() -> Arc<Idle> {
    Idle::new(|_| Some(900.0))
}

#[tokio::test]
async fn an_idle_read_session_is_archived_and_a_recent_one_is_not() {
    assert_eq!(verdict(&session("a", 8.0)).await, Some(Action::Archive));
    assert_eq!(verdict(&session("a", 6.9)).await, None);
    // The age is the activity; a session without one is never judged.
    assert_eq!(verdict(&Session { activity_at: 0.0, ..session("a", 30.0) }).await, None);
}

/// Each exemption on its own: the same idle session, with only that fact changed, is left alone.
macro_rules! exempt {
    ($name:ident, |$s:ident| $change:expr) => {
        #[tokio::test]
        async fn $name() {
            let mut $s = session("a", 30.0);
            assert_eq!(verdict(&$s).await, Some(Action::Archive), "the unexempted session is archived");
            $change;
            assert_eq!(verdict(&$s).await, None);
        }
    };
}

exempt!(a_favorite_is_exempt, |s| s.favorite = true);
exempt!(an_agent_home_is_exempt, |s| s.agent_home = true);
exempt!(a_room_log_is_exempt, |s| s.agent_room = true);
exempt!(an_agent_mode_chat_is_exempt, |s| s.agent_mode = true);
exempt!(an_automation_is_exempt, |s| s.automation = true);
exempt!(a_task_a_bot_run_made_is_exempt, |s| s.task_run = true);
exempt!(a_sub_agent_session_is_exempt, |s| s.agent_session = true);
exempt!(a_running_session_is_exempt, |s| s.working = true);
exempt!(a_session_open_in_a_window_is_exempt, |s| s.visible = true);
exempt!(a_scheduled_quota_resume_is_exempt, |s| s.scheduled_resume = true);
exempt!(background_jobs_the_shell_runtime_counts_are_exempt, |s| s.shell_jobs = true);
exempt!(unread_output_is_exempt, |s| {
    s.read_message_count = Some(2.0);
    s.message_count = 4.0;
    s.incoming_tail = Some(vec![3.0, 4.0]);
});
exempt!(unread_output_without_a_tail_is_exempt, |s| {
    s.read_message_count = Some(2.0);
    s.message_count = 4.0;
});
#[tokio::test]
async fn the_approval_grace_is_a_day_so_it_cannot_outlast_the_shortest_archive_window() {
    // Node's grace (`now - activity < 1 day`) only matters under an archive window shorter than a day; the shortest offered is
    // one day, so a session idle that long and waiting on the user is archived, as in Node.
    let waiting = Session { awaiting_approval: true, ..session("a", 1.0) };
    let one_day = Policy { archive_days: 1, delete_days: 0 };
    assert_eq!(verdict_with(&Fake::with(vec![]), &waiting, &record(), one_day).await, Some(Action::Archive));
}

#[tokio::test]
async fn a_read_cursor_at_the_end_or_none_at_all_is_not_unread() {
    let waiting = Session { awaiting_approval: true, ..session("a", 9.0) };
    assert_eq!(verdict(&waiting).await, Some(Action::Archive));
    // Read up to the last message, or a tail of messages already read: nothing unread.
    let read = Session { read_message_count: Some(4.0), incoming_tail: Some(vec![3.0, 4.0]), ..session("a", 9.0) };
    assert_eq!(verdict(&read).await, Some(Action::Archive));
    let seen = Session { read_message_count: Some(2.0), incoming_tail: Some(vec![1.0, 2.0]), ..session("a", 9.0) };
    assert_eq!(verdict(&seen).await, Some(Action::Archive));
    // Never read on any surface: reads as seen.
    assert_eq!(verdict(&Session { read_message_count: None, ..session("a", 9.0) }).await, Some(Action::Archive));
}

#[tokio::test]
async fn a_live_sub_session_exempts_from_the_archive() {
    let host = Fake::with(vec![]);
    let s = session("a", 30.0);
    assert_eq!(verdict_with(&host, &s, &record(), POLICY).await, Some(Action::Archive));
    host.state().live_sub.insert("a".into());
    assert_eq!(verdict_with(&host, &s, &record(), POLICY).await, None);
}

#[tokio::test]
async fn a_restored_session_is_spared_until_it_is_used_again() {
    let mut record = record();
    let host = Fake::with(vec![]);
    let s = session("a", 30.0);
    // Restored after its last use: kept out, however old.
    record.restored.insert("a".into(), NOW - days(1.0));
    assert_eq!(verdict_with(&host, &s, &record, POLICY).await, None);
    // Used again after the restore, and idle past the window since: it ages from that use like any other.
    // (Its last use was 30 days ago, so a restore 40 days ago is before it.)
    record.restored.insert("a".into(), NOW - days(40.0));
    assert_eq!(verdict_with(&host, &s, &record, POLICY).await, Some(Action::Archive));
    // Used again but not yet old enough.
    assert_eq!(verdict_with(&host, &session("a", 3.0), &record, POLICY).await, None);
}

fn archived(id: &str) -> Session {
    Session { archived: true, ..session(id, 90.0) }
}

/// [`archived`] `days_ago` days ago, as a read carries it.
fn stamped(id: &str, days_ago: f64) -> Session {
    Session { archived_stamp: Some(NOW - days(days_ago)), ..archived(id) }
}

#[tokio::test]
async fn an_archived_session_is_deleted_once_its_archive_is_old_enough() {
    let host = Fake::with(vec![]);
    // No stamp: the archive's age is unknown, nothing is deleted.
    assert_eq!(verdict_with(&host, &archived("a"), &record(), POLICY).await, None);
    assert_eq!(verdict_with(&host, &stamped("a", 29.9), &record(), POLICY).await, None);
    assert_eq!(verdict_with(&host, &stamped("a", 30.0), &record(), POLICY).await, Some(Action::Delete));
    // The delete window runs from the archive, not from the last activity: a long-idle session archived today is kept.
    assert_eq!(verdict_with(&host, &stamped("a", 0.0), &record(), POLICY).await, None);
}

#[tokio::test]
async fn an_archive_from_before_the_feature_counts_from_its_start() {
    let host = Fake::with(vec![]);
    let s = stamped("a", 100.0);
    // The feature first ran 5 days ago: the archive is aged from then.
    let recent = RetentionRecord { enabled_at: NOW - days(5.0), restored: HashMap::new() };
    assert_eq!(verdict_with(&host, &s, &recent, POLICY).await, None);
    let started = RetentionRecord { enabled_at: NOW - days(30.0), restored: HashMap::new() };
    assert_eq!(verdict_with(&host, &s, &started, POLICY).await, Some(Action::Delete));
}

#[tokio::test]
async fn the_delete_step_off_deletes_nothing_and_the_archive_step_off_archives_nothing() {
    let host = Fake::with(vec![]);
    let off_delete = Policy { archive_days: 7, delete_days: 0 };
    assert_eq!(verdict_with(&host, &stamped("a", 100.0), &record(), off_delete).await, None);
    let off_archive = Policy { archive_days: 0, delete_days: 30 };
    assert_eq!(verdict_with(&host, &session("b", 99.0), &record(), off_archive).await, None);
    assert_eq!(verdict_with(&host, &stamped("a", 100.0), &record(), off_archive).await, Some(Action::Delete));
}

#[tokio::test]
async fn a_favorite_busy_or_jobbed_archived_session_is_not_deleted() {
    let host = Fake::with(vec![]);
    assert_eq!(verdict_with(&host, &stamped("a", 100.0), &record(), POLICY).await, Some(Action::Delete));
    assert_eq!(verdict_with(&host, &Session { favorite: true, ..stamped("a", 100.0) }, &record(), POLICY).await, None);
    assert_eq!(verdict_with(&host, &Session { visible: true, ..stamped("a", 100.0) }, &record(), POLICY).await, None);
    assert_eq!(verdict_with(&host, &Session { shell_jobs: true, ..stamped("a", 100.0) }, &record(), POLICY).await, None);
}

#[tokio::test]
async fn the_plan_orders_oldest_first_and_a_pass_archives_before_it_deletes() {
    let host = Fake::with(vec![session("new", 8.0), session("old", 40.0), session("mid", 20.0), archived("gone")]);
    host.state().stamps.insert("gone".into(), NOW - days(31.0));
    let report = pass(&host).await.unwrap();
    assert_eq!(host.state().archived, ["old", "mid", "new"]);
    assert_eq!(report.archived, ["old", "mid", "new"]);
    assert_eq!(report.deleted, ["gone"]);
    // Nothing archived in this pass is deleted in it: its stamp is today's.
    assert!(host.state().sessions.iter().any(|s| s.id == "old"));
    assert_eq!(host.state().logs, ["[mixdog-session] auto-retention: archived 3, deleted 1, kept 0, refused 0"]);
}

#[tokio::test]
async fn a_pass_reads_the_setting_afresh_and_a_turned_off_policy_does_nothing() {
    let host = Fake::with(vec![session("a", 40.0), session("b", 40.0)]);
    host.state().policy = Some(Policy { archive_days: 0, delete_days: 0 });
    assert_eq!(pass(&host).await, None);
    // An invalid stored value: the pass does nothing rather than act on a guess.
    host.state().policy = None;
    assert_eq!(pass(&host).await, None);
    // Changed in Settings between passes: applies to the next one.
    host.state().policy = Some(Policy { archive_days: 7, delete_days: 0 });
    assert_eq!(pass(&host).await.unwrap().archived.len(), 2);
    // Delete turned on afterwards: the sessions archived above (stamped today) are not due, an older archive is.
    host.state().stamps.insert("b".into(), NOW - days(31.0));
    host.state().policy = Some(Policy { archive_days: 7, delete_days: 30 });
    let report = pass(&host).await.unwrap();
    assert_eq!(report.deleted, ["b"]);
    assert!(host.state().sessions.iter().any(|s| s.id == "a"));
}

/// `SESSION_RETENTION_PASS_CAP`: fifty candidates a pass, oldest first; the rest wait for the passes after it.
#[tokio::test]
async fn a_pass_examines_at_most_fifty_and_the_rest_wait_for_the_next() {
    let host = Fake::with(aged(120));
    let mut pending = HashSet::new();
    assert_eq!(pass_over(&host, &mut pending).await.unwrap().archived, names(0..50));
    assert_eq!(pass_over(&host, &mut pending).await.unwrap().archived, names(50..100));
    assert_eq!(pass_over(&host, &mut pending).await.unwrap().archived, names(100..120));
    assert_eq!(host.state().archived.len(), 120);
}

/// The plan reads nothing beyond the one listing (it carries the archive stamps of the sessions and of their sub-agent sessions,
/// and the shell counts): of 120 old sessions, each with a sub-agent session used yesterday and archived since, a pass reads
/// afresh only the ones it examines, one fresh judgment for each archive, as the session runtime's archive makes it.
#[tokio::test]
async fn a_pass_reads_afresh_only_the_archives_it_examines_once_each() {
    let host = Fake::with(aged(120));
    for id in names(0..120) {
        let child = format!("{id}_child");
        host.state().children.insert(id, vec![(child.clone(), NOW - days(1.0))]);
        host.state().stamps.insert(child, NOW - days(0.5));
    }
    assert_eq!(pass(&host).await.unwrap().archived, names(0..50));
    let state = host.state();
    assert_eq!((state.listings, state.fresh_reads), (1, 50));
    assert_eq!(state.sub_reads.iter().filter(|(_, listed)| listed.is_none()).count(), 50, "one fresh read of the sub-agent sessions each");
    assert_eq!(state.child_stamp_reads, 50, "the plan read no sub-agent session's archive on its own");
}

/// A sub-agent session used recently and not archived keeps its parent out of the archive.
#[tokio::test]
async fn a_recently_used_unarchived_sub_session_keeps_its_parent() {
    let host = Fake::with(vec![session("parent", 40.0)]);
    host.state().children.insert("parent".into(), vec![("child".into(), NOW - days(1.0))]);
    assert!(pass(&host).await.unwrap().archived.is_empty());
    host.state().stamps.insert("child".into(), NOW - days(0.5));
    assert_eq!(pass(&host).await.unwrap().archived, ["parent"]);
}

/// The same for deletes: a fresh read before its judgment and one after the worktree check, each delete alone.
#[tokio::test]
async fn a_pass_reads_afresh_only_the_deletes_it_examines() {
    let host = Fake::with(names(0..120).iter().map(|id| archived(id)).collect());
    for (n, id) in names(0..120).into_iter().enumerate() {
        host.state().stamps.insert(id, NOW - days(100.0 - n as f64 * 0.1));
    }
    assert_eq!(pass(&host).await.unwrap().deleted, names(0..50));
    let state = host.state();
    assert_eq!((state.listings, state.fresh_reads, state.wt_entered), (1, 100, 50));
}

/// A session that cannot be read right before its action holds back none of the others.
#[tokio::test]
async fn a_session_that_cannot_be_read_holds_back_no_other() {
    let host = Fake::with(vec![session("unreadable", 50.0), archived("unread"), session("good", 40.0), archived("gone")]);
    host.state().stamps.extend([("unread".to_owned(), NOW - days(60.0)), ("gone".to_owned(), NOW - days(50.0))]);
    host.state().failing.extend(["unreadable".to_owned(), "unread".to_owned()]);
    let report = pass(&host).await.expect("the pass runs");
    assert_eq!((report.archived, report.deleted, report.failed), (vec!["good".to_owned()], vec!["gone".to_owned()], 2));
    assert!(host.state().sessions.iter().any(|s| s.id == "unread"));
}

/// More refused candidates than a pass examines do not starve the newer ones: a candidate examined in this sweep waits until the
/// sweep's others had their turn.
#[tokio::test]
async fn candidates_refused_beyond_the_cap_do_not_hold_back_newer_ones() {
    let host = Fake::with(aged(70));
    for id in names(0..60) {
        host.state().archive_refusals.insert(id, "attached".into());
    }
    let mut pending = HashSet::new();
    let first = pass_over(&host, &mut pending).await.unwrap();
    assert_eq!((first.refused, first.archived), (names(0..50), Vec::new()));
    let second = pass_over(&host, &mut pending).await.unwrap();
    assert_eq!((second.refused, second.archived), (names(50..60), names(60..70)));
    // The sweep is over: the next one examines the refused ones again.
    assert_eq!(pass_over(&host, &mut pending).await.unwrap().refused, names(0..50));
}

/// The user comes back during a pass: it stops before the next session, and the rest are left to a later pass.
#[tokio::test]
async fn a_pass_stops_when_the_computer_is_in_use_again() {
    let host = Fake::with(vec![session("a", 40.0), session("b", 30.0), session("c", 20.0)]);
    let clock = || NOW;
    let mut pending = HashSet::new();
    // Idle when asked before "a", in use when asked before "b".
    let back = Idle::new(|asked| Some(if asked == 0 { 900.0 } else { 0.0 }));
    let control = Control { idle: Some(&*back), pending: &mut pending };
    let report = run_pass(&host, &clock, &CancellationToken::new(), &Arc::default(), control).await.unwrap().unwrap();
    assert_eq!(report.archived, ["a"]);
    let idle = idle_always();
    let control = Control { idle: Some(&*idle), pending: &mut pending };
    let report = run_pass(&host, &clock, &CancellationToken::new(), &Arc::default(), control).await.unwrap().unwrap();
    assert_eq!(report.archived, ["b", "c"]);
}

#[tokio::test]
async fn a_session_kept_for_its_worktree_is_kept_and_the_rest_are_deleted() {
    let host = Fake::with(vec![archived("held"), archived("other")]);
    host.state().stamps.insert("held".into(), NOW - days(60.0));
    host.state().stamps.insert("other".into(), NOW - days(50.0));
    host.state().worktree.insert("held".into());
    let report = pass(&host).await.unwrap();
    assert_eq!(report.kept_for_worktree, ["held"]);
    assert_eq!(report.deleted, ["other"]);
    assert!(host.state().sessions.iter().any(|s| s.id == "held"), "a worktree with work keeps its session");
    assert_eq!(host.state().logs, ["[mixdog-session] auto-retention: archived 0, deleted 1, kept 1, refused 0"]);
}

#[tokio::test]
async fn a_delete_the_core_refuses_leaves_the_session_intact() {
    let host = Fake::with(vec![archived("a"), archived("b")]);
    for id in ["a", "b"] {
        host.state().stamps.insert(id.into(), NOW - days(60.0));
    }
    host.state().refusals.insert("a".into(), "busy".into());
    let report = pass(&host).await.unwrap();
    assert_eq!(report.refused, ["a"]);
    assert_eq!(report.deleted, ["b"]);
    let state = host.state();
    assert!(state.sessions.iter().any(|s| s.id == "a" && s.archived), "still there, still archived");
    assert!(state.archived.is_empty(), "a refused delete archives nothing");
    // The core was asked with the activity the pass read.
    assert!(state.deleted_asked.iter().any(|(id, at)| id == "a" && *at == NOW - days(90.0)));
    assert_eq!(state.logs, ["[mixdog-session] auto-retention: archived 0, deleted 1, kept 0, refused 1"]);
}

/// Planned from the listing, but its fresh read shows it on screen.
struct Opens(Fake);

#[async_trait]
impl AutoRetentionHost for Opens {
    fn policy(&self) -> Option<Policy> {
        self.0.policy()
    }
    fn identity(&self) -> Arc<PolicyIdentity> {
        self.0.identity()
    }
    async fn record(&self) -> Result<RetentionRecord, String> {
        self.0.record().await
    }
    async fn sessions(&self) -> Result<Listing, String> {
        self.0.sessions().await
    }
    async fn session(&self, id: &str) -> Result<Option<Session>, String> {
        Ok(self.0.session(id).await?.map(|s| Session { visible: true, ..s }))
    }
    async fn sub_sessions(&self, id: &str, now: f64, window: f64, listed: Option<&AgentRows>) -> Result<Option<Vec<(String, f64)>>, String> {
        self.0.sub_sessions(id, now, window, listed).await
    }
    async fn archive_tree(&self, id: &str, now: f64, policy: Policy, admit: Admit) -> Result<TreeOutcome, String> {
        self.0.archive(self, id, now, policy, admit).await
    }
    async fn delete_if_idle(&self, id: &str, last_used_at: f64, activity: f64, cancel: &CancellationToken) -> Result<IdleDelete, String> {
        self.0.delete_if_idle(id, last_used_at, activity, cancel).await
    }
    async fn worktree_work(&self, id: &str) -> Result<bool, String> {
        self.0.worktree_work(id).await
    }
    fn log(&self, line: &str) {
        self.0.log(line);
    }
}

#[tokio::test]
async fn a_session_that_became_exempt_before_it_was_acted_on_is_left_alone() {
    let host = Opens(Fake::with(vec![session("a", 40.0)]));
    let clock = || NOW;
    let control = Control { idle: None, pending: &mut HashSet::new() };
    let report = run_pass(&host, &clock, &CancellationToken::new(), &Arc::default(), control).await.unwrap().unwrap();
    assert_eq!(report.skipped, ["a"]);
    assert!(host.0.state().archived.is_empty());
}

#[tokio::test]
async fn a_stopped_pass_acts_on_nothing_further() {
    let host = Fake::with(vec![session("a", 40.0)]);
    let stopped = CancellationToken::new();
    stopped.cancel();
    let clock = || NOW;
    let control = Control { idle: None, pending: &mut HashSet::new() };
    assert_eq!(run_pass(&host, &clock, &stopped, &Arc::default(), control).await.unwrap(), None, "stopped before the plan");
    assert!(host.state().archived.is_empty());
}

// ---- the cycle ----------------------------------------------------------------------------------------------------------

async fn until(what: &str, mut ready: impl FnMut() -> bool) {
    for _ in 0..1000 {
        if ready() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("timed out waiting for {what}");
}

/// The wall clock the cycle reads, moved by the paused runtime: [`NOW`] at the start.
fn paused_clock() -> Arc<dyn Fn() -> f64 + Send + Sync> {
    // `start` spawns on the runtime's lanes, which a test process installs first.
    mixdog_rt::testing::tokens();
    let began = mixdog_rt::time::Instant::now();
    Arc::new(move || NOW + began.elapsed().as_millis() as f64)
}

const MINUTE: Duration = Duration::from_secs(60);

/// A core that keeps running: no pass at start, after the 10-minute start delay or before the first 15-minute interval; then one
/// each interval, and a session that ages past the archive window after the start is archived by the next one.
#[tokio::test(start_paused = true)]
async fn a_pass_runs_every_fifteen_minutes_and_takes_a_session_that_aged_past_the_window_since_the_start() {
    // Seven days idle less 20 minutes at the start: not due at the first pass (15 minutes), due at the second (30).
    let ageing = session("ageing", 7.0 - 20.0 / (24.0 * 60.0));
    let host = Arc::new(Fake::with(vec![session("old", 40.0), ageing]));
    let stop = CancellationToken::new();
    let task = start(host.clone(), idle_always(), paused_clock(), stop.clone(), Arc::default());
    mixdog_rt::time::sleep(10 * MINUTE + Duration::from_millis(1)).await;
    assert_eq!(host.state().listings, 0, "nothing at start or once the start delay is over");
    mixdog_rt::time::sleep(5 * MINUTE - Duration::from_millis(2)).await;
    assert_eq!(host.state().listings, 0, "nothing before the first interval");
    mixdog_rt::time::sleep(Duration::from_millis(2)).await;
    assert_eq!(host.state().archived, ["old"], "the first pass; the ageing session is not yet idle seven days");
    mixdog_rt::time::sleep(15 * MINUTE).await;
    assert_eq!(host.state().archived, ["old", "ageing"]);
    assert_eq!(host.state().listings, 2, "one pass each interval");
    stop.cancel();
    task.await.unwrap();
}

/// A tick finds the computer in use (input 14:59 ago), or cannot learn its idle time (no desktop host): no pass. Idle 15 minutes:
/// the next tick runs one.
#[tokio::test(start_paused = true)]
async fn no_pass_runs_while_the_computer_is_in_use_or_its_idle_time_is_unknown() {
    let host = Arc::new(Fake::with(vec![session("old", 40.0)]));
    let seconds = Arc::new(Mutex::new(Some(899.0)));
    let idle = {
        let seconds = seconds.clone();
        Idle::new(move |_| *seconds.lock().unwrap())
    };
    let stop = CancellationToken::new();
    let task = start(host.clone(), idle, paused_clock(), stop.clone(), Arc::default());
    mixdog_rt::time::sleep(15 * MINUTE + Duration::from_millis(1)).await;
    assert_eq!(host.state().listings, 0, "in use");
    *seconds.lock().unwrap() = None;
    mixdog_rt::time::sleep(15 * MINUTE).await;
    assert_eq!(host.state().listings, 0, "an unknown idle time is not idle");
    *seconds.lock().unwrap() = Some(900.0);
    mixdog_rt::time::sleep(15 * MINUTE).await;
    assert_eq!(host.state().archived, ["old"]);
    stop.cancel();
    task.await.unwrap();
}

/// A pass that outlasts the interval: the tick due while it runs starts nothing, the next pass falls on the interval after it
/// ends, and two never run together.
#[tokio::test(start_paused = true)]
async fn a_tick_that_falls_during_a_pass_starts_no_extra_pass() {
    let host = Arc::new(Fake::with(vec![session("a", 40.0), session("b", 30.0)]));
    host.state().hold = true;
    let stop = CancellationToken::new();
    let task = start(host.clone(), idle_always(), paused_clock(), stop.clone(), Arc::default());
    // The first pass begins at 15 minutes and is held inside its first archive until 31.
    mixdog_rt::time::sleep(31 * MINUTE).await;
    assert_eq!(host.state().entered, 1);
    host.state().hold = false;
    host.state().gate.notify_one();
    mixdog_rt::time::sleep(Duration::from_millis(1)).await;
    assert_eq!(host.state().archived, ["a", "b"], "the first pass has finished");
    assert_eq!(host.state().listings, 1, "the tick due at 30 minutes started nothing");
    mixdog_rt::time::sleep(14 * MINUTE).await;
    assert_eq!(host.state().listings, 2, "the next pass at 45 minutes");
    assert_eq!(host.state().max_active, 1, "never two at once");
    stop.cancel();
    task.await.unwrap();
}

/// A stop while the worktree check hangs: the check is abandoned, the cycle ends within a bound with the check still held, and
/// nothing is deleted.
#[tokio::test(start_paused = true)]
async fn shutdown_while_the_worktree_check_hangs_ends_the_cycle_and_deletes_nothing() {
    let host = due_for_delete();
    let stop = CancellationToken::new();
    let task = start(host.clone(), idle_always(), paused_clock(), stop.clone(), Arc::default());
    mixdog_rt::time::sleep(15 * MINUTE + Duration::from_millis(1)).await;
    assert_eq!(host.state().wt_entered, 1, "the pass is inside the worktree check");
    stop.cancel();
    mixdog_rt::time::timeout(Duration::from_secs(5), task).await.expect("the cycle ends").unwrap();
    assert!(host.state().deleted_asked.is_empty(), "the core was never asked to delete");
    assert!(host.state().sessions.iter().any(|s| s.id == "a"));
}

/// A stop that comes before the archive under way is admitted admits nothing, and no other archive starts.
#[tokio::test(start_paused = true)]
async fn shutdown_mid_pass_admits_nothing_further() {
    let host = Arc::new(Fake::with(vec![session("a", 40.0), session("b", 30.0), session("c", 20.0)]));
    host.state().hold = true;
    let stop = CancellationToken::new();
    let task = start(host.clone(), idle_always(), paused_clock(), stop.clone(), Arc::default());
    mixdog_rt::time::sleep(15 * MINUTE + Duration::from_millis(1)).await;
    assert_eq!(host.state().entered, 1, "the first archive has begun");
    stop.cancel();
    host.state().hold = false;
    host.state().gate.notify_one();
    mixdog_rt::time::timeout(Duration::from_secs(5), task).await.expect("the task ends").unwrap();
    assert!(host.state().archived.is_empty(), "the archive not yet admitted commits nothing");
    assert_eq!(host.state().entered, 1, "no other archive starts");
}

// ---- admission: what is judged is what the owner of each fact admits --------------------------------------------------------

/// Drives one pass on a task, so the test can act while it waits inside a read.
fn spawn_pass(host: &Arc<Fake>, cancel: &CancellationToken) -> tokio::task::JoinHandle<Option<Report>> {
    let (host, cancel) = (host.clone(), cancel.clone());
    tokio::spawn(async move {
        let clock = || NOW;
        run_pass(&*host, &clock, &cancel, &Arc::default(), Control { idle: None, pending: &mut HashSet::new() }).await.unwrap()
    })
}

fn due_for_delete() -> Arc<Fake> {
    let host = Arc::new(Fake::with(vec![archived("a")]));
    host.state().stamps.insert("a".into(), NOW - days(60.0));
    host.state().wt_hold = true;
    host
}

#[tokio::test]
async fn the_delete_option_turned_off_while_the_worktree_check_is_pending_deletes_nothing() {
    let host = due_for_delete();
    let task = spawn_pass(&host, &CancellationToken::new());
    until("the worktree check to begin", || host.state().wt_entered == 1).await;
    // Settings changed: the policy read now has the delete step off (the cancel of the cycle may not have fired yet).
    host.state().policy = Some(Policy { archive_days: 7, delete_days: 0 });
    host.state().wt_gate.notify_one();
    let report = task.await.unwrap().unwrap();
    assert!(host.state().deleted_asked.is_empty(), "the core was never asked to delete");
    assert!(report.deleted.is_empty());
    assert!(host.state().sessions.iter().any(|s| s.id == "a"));
}

/// A turn on the archived session while its worktree is checked: the judgment made before the check no longer holds, and the
/// delete is not asked for at stamps read after it.
#[tokio::test(start_paused = true)]
async fn activity_during_the_worktree_check_stops_the_delete() {
    let host = due_for_delete();
    let task = spawn_pass(&host, &CancellationToken::new());
    until("the worktree check to begin", || host.state().wt_entered == 1).await;
    {
        let mut state = host.state();
        let used = state.sessions.iter_mut().find(|s| s.id == "a").unwrap();
        used.last_used_at = NOW;
        used.activity_stamp = NOW;
    }
    host.state().wt_gate.notify_one();
    let report = task.await.unwrap().unwrap();
    assert_eq!(report.skipped, ["a"]);
    assert!(host.state().deleted_asked.is_empty(), "the core was never asked to delete");
    assert!(host.state().sessions.iter().any(|s| s.id == "a"));
}

/// Only `updatedAt` moves while the worktree is checked, `lastUsedAt` (and so the stamps the delete states) as it was: the
/// session changed since it was judged, and no delete is asked for.
#[tokio::test(start_paused = true)]
async fn an_updated_at_change_during_the_worktree_check_stops_the_delete() {
    let host = due_for_delete();
    let task = spawn_pass(&host, &CancellationToken::new());
    until("the worktree check to begin", || host.state().wt_entered == 1).await;
    host.state().sessions.iter_mut().find(|s| s.id == "a").unwrap().updated_at = NOW;
    host.state().wt_gate.notify_one();
    let report = task.await.unwrap().unwrap();
    assert_eq!(report.skipped, ["a"]);
    assert!(host.state().deleted_asked.is_empty(), "the core was never asked to delete");
}

#[tokio::test]
async fn a_child_that_completed_a_turn_just_before_the_final_judgment_keeps_parent_and_child() {
    let host = Fake::with(vec![session("parent", 40.0)]);
    host.state().children.insert("parent".into(), vec![("child".into(), NOW - days(40.0))]);
    // The listing (the plan) saw the child idle; the final judgment reads it afresh, and it has just completed a turn.
    host.state().live_sub_fresh.insert("parent".into());
    let report = pass(&host).await.unwrap();
    assert_eq!(report.skipped, ["parent"]);
    assert!(host.state().archived.is_empty(), "neither the parent nor its child is archived");
}

/// Each pass plans over the agent-only rows its own listing read, never an earlier pass's, and every judgment before an action
/// reads them afresh.
#[tokio::test]
async fn each_plan_reads_sub_sessions_from_its_own_listing_and_each_action_afresh() {
    let host = Fake::with(vec![session("parent", 40.0)]);
    host.state().agent_rows = agent_rows(&["child"]);
    pass(&host).await.unwrap();
    host.state().sessions.push(session("late", 40.0));
    host.state().agent_rows = agent_rows(&["child2"]);
    pass(&host).await.unwrap();
    let listed = |ids: &[&str]| Some(ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>());
    assert_eq!(
        host.state().sub_reads,
        [("parent".to_owned(), listed(&["child"])), ("parent".to_owned(), None), ("late".to_owned(), listed(&["child2"])), ("late".to_owned(), None)]
    );
    assert_eq!(host.state().archived, ["parent", "late"]);
}

#[tokio::test]
async fn an_archive_is_asked_for_under_the_policy_its_judgment_read() {
    let host = Fake::with(vec![session("parent", 40.0)]);
    host.state().children.insert("parent".into(), vec![("child".into(), 222.0)]);
    pass(&host).await.unwrap();
    assert_eq!(host.state().trees, [("parent".to_owned(), POLICY)]);
}

/// The policy identity moved after the judgment (an install of a changed policy): the archive is not admitted, the pass skips it.
#[tokio::test]
async fn an_archive_judged_under_a_policy_identity_that_moved_is_skipped() {
    let host = Fake::with(vec![session("a", 40.0)]);
    host.state().hold = true;
    let host = Arc::new(host);
    let task = spawn_pass(&host, &CancellationToken::new());
    until("the archive to begin", || host.state().entered == 1).await;
    host.state().identity.moved();
    host.state().hold = false;
    host.state().gate.notify_one();
    let report = task.await.unwrap().unwrap();
    assert_eq!(report.skipped, ["a"]);
    assert!(host.state().archived.is_empty());
}

#[tokio::test]
async fn an_archive_the_actor_refuses_is_counted_refused_and_changes_nothing() {
    let host = Fake::with(vec![session("a", 40.0), session("b", 30.0)]);
    host.state().archive_refusals.insert("a".into(), "attached".into());
    let report = pass(&host).await.unwrap();
    assert_eq!(report.refused, ["a"]);
    assert_eq!(report.archived, ["b"]);
    assert!(host.state().sessions.iter().any(|s| s.id == "a" && !s.archived));
}
