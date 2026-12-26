//! The cleanup policy: which managed worktrees an automatic pass removes, longest idle first
//! ([`select_worktree_cleanup`], pure), and the pass itself. A clean worktree whose branch is
//! merged goes once nothing used it for `unused_days`, or after a day while there are more of
//! them than the limit allows; its conversation keeps the branch and makes the checkout again when
//! it goes on. A worktree with work in it only loses its reproducible folders. The session layer
//! supplies activity and favorites. The first removal on a data directory is announced and waits.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use mixdog_js::locale_compare;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::error::ScmFailure;
use crate::locks::path_key;
use crate::repo::on_lane;
use crate::worktree::housekeeping::remnant;
use crate::worktree::manager::Worktrees;
use crate::worktree::manager::is_pinned;
use crate::worktree::manager::is_snapshot;
use crate::worktree::prune::Pruned;
use crate::worktree::reconcile::CleanupRules;
use crate::worktree::reconcile::ReconcileOptions;
use crate::worktree::reconcile::ReconcileReport;
use crate::worktree::reconcile::cleanup_wants;
use crate::worktree::reconcile::describe;
use crate::worktree::registry::STORE_DIR;
use crate::worktree::registry::WorktreeRecord;
use crate::worktree::removal::Auto;
use crate::worktree::removal::AutoOptions;
use crate::worktree::removal::FINAL_DIRTY_CHECK_TIMEOUT;
use crate::worktree::removal::Idle;
use crate::worktree::removal::InUse;
use crate::worktree::removal::Judged;
use crate::worktree::removal::RemoveRequest;
use crate::worktree::settings::WorktreeSettings;

/// A worktree used within this time is never cleaned up automatically: the archive rules ask for no more, and a volume that
/// runs out of space for no more than this.
pub const CLEANUP_MIN_AGE_MS: i64 = 60 * 60_000;
/// At most this many count/age removals per pass.
pub const CLEANUP_MAX_REMOVALS: usize = 20;
/// A worktree with work in it loses its reproducible folders after this long.
const PRUNE_IDLE_MS: i64 = 7 * DAY_MS;
const DAY_MS: i64 = 24 * 60 * 60_000;
/// The first removal waits this long after its notice: longer than the two passes of a start are apart, short of the hour to the
/// next one.
const NOTICE_WAIT_MS: i64 = 50 * 60_000;
const NOTICE_FILE: &str = "first-cleanup.json";

/// One managed worktree as the policy sees it (an inspected list row, `in_use` added).
#[derive(Clone, Debug, Default)]
pub struct CleanupRow {
    pub id: String,
    pub repo_common_dir: String,
    pub is_snapshot: bool,
    pub state: String,
    pub dirty: u64,
    pub unmerged: u64,
    pub in_use: bool,
    pub owner_session_id: Option<String>,
    pub shared_session_ids: Vec<String>,
    pub created_at: i64,
    /// The last use the checkout itself shows (its files, HEAD, its owner's claim).
    pub used_at: i64,
    /// No stored conversation keeps it: the reconcile's to judge, not the limits'.
    pub orphaned: bool,
    /// The user keeps it.
    pub pinned: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CleanupReason {
    Count,
    Age,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selected {
    pub id: String,
    pub reason: CleanupReason,
    pub last_active_at: i64,
    /// Any use after this keeps it.
    pub before: i64,
}

pub struct SelectOptions<'a> {
    pub now: i64,
    /// Session id → last conversation turn.
    pub activity: &'a HashMap<String, i64>,
    pub favorite_session_ids: &'a HashSet<String>,
    /// The unverified preview: which candidates are dirty or unmerged is unknown, so any could
    /// fill the excess, and the per-pass cap does not apply.
    pub potential: bool,
    pub repo_common_dir: Option<&'a str>,
    pub max_removals: usize,
    /// The idle time that is enough instead of the limits' own (the volume runs out of space).
    pub idle_ms: Option<i64>,
}

impl SelectOptions<'_> {
    /// The shortest idle time any limit takes.
    fn floor(&self) -> i64 {
        self.idle_ms.unwrap_or(DAY_MS)
    }
}

/// A row's last activity: its newest session's last turn or a use of the checkout, else its creation.
pub fn row_activity(row: &CleanupRow, activity: &HashMap<String, i64>) -> i64 {
    let newest = row.created_at.max(row.used_at).max(0);
    row.owner_session_id.iter().chain(row.shared_session_ids.iter()).filter_map(|id| activity.get(id)).copied().fold(newest, i64::max)
}

/// Every rule of [`select_worktree_cleanup`] but the dirty and merge checks: a row it rejects is never picked. An open owner
/// does not reject it: the checkout comes back when the conversation goes on.
fn pickable_when_clean(row: &CleanupRow, options: &SelectOptions<'_>) -> bool {
    row.state == "ready"
        && !row.is_snapshot
        && !row.in_use
        && !row.pinned
        && row.shared_session_ids.is_empty()
        && !row.owner_session_id.as_ref().is_some_and(|id| options.favorite_session_ids.contains(id))
        && options.now - row_activity(row, options.activity) >= options.floor()
}

/// Whether a row counts towards the limit: one that holds work does not, or it would make others go and stay itself.
fn counts(row: &CleanupRow) -> bool {
    row.dirty == 0 && row.unmerged == 0 && !row.is_snapshot && row.state == "ready"
}

/// Ready branch worktrees that are clean, merged, not in use, not kept by the user, not shared, not a favorite
/// session's and idle, chosen by the unused-days then the count limit, longest idle first.
pub fn select_worktree_cleanup(rows: &[CleanupRow], settings: &WorktreeSettings, options: &SelectOptions<'_>) -> Vec<Selected> {
    if !settings.auto_cleanup {
        return Vec::new();
    }
    let mut candidates: Vec<(&CleanupRow, i64)> = rows
        .iter()
        .filter(|row| row.dirty == 0 && row.unmerged == 0 && !row.orphaned && pickable_when_clean(row, options))
        .map(|row| (row, row_activity(row, options.activity)))
        .collect();
    candidates.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| locale_compare(&a.0.id, &b.0.id)));
    let aged_before = (settings.unused_days > 0).then(|| options.now - options.idle_ms.unwrap_or(settings.unused_days as i64 * DAY_MS));
    let counted = rows.iter().filter(|row| counts(row)).count();
    let mut excess = if settings.max_worktrees > 0 { counted as i64 - settings.max_worktrees as i64 } else { 0 };
    let scope = options.repo_common_dir.map(|dir| path_key(Path::new(dir)));
    let mut picked = Vec::new();
    for (row, active) in candidates {
        let over = excess > 0;
        let aged = aged_before.is_some_and(|before| active <= before);
        if !over && !aged {
            continue;
        }
        if !options.potential {
            excess -= 1;
        }
        // The limits count every repository; a scoped cleanup drops the others' picks before the cap.
        if scope.as_ref().is_some_and(|scope| path_key(Path::new(&row.repo_common_dir)) != *scope) {
            continue;
        }
        picked.push(Selected {
            id: row.id.clone(),
            reason: if aged { CleanupReason::Age } else { CleanupReason::Count },
            last_active_at: active,
            before: aged_before.filter(|_| !over).unwrap_or(options.now - options.floor()),
        });
    }
    if !options.potential {
        picked.truncate(options.max_removals);
    }
    picked
}

/// What the session layer knows, read at use time (Node reads the session store, the desktop's
/// sidebar and the shell-job records). An unreadable store is an `Err`: it never reads as "no
/// sessions", which would make every worktree look orphaned.
#[async_trait::async_trait]
pub trait SessionSource: Send + Sync {
    /// Ids of every session record in the store, tombstones included.
    async fn stored_session_ids(&self) -> Result<HashSet<String>, ScmFailure>;
    /// Favorite session ids from the attached desktop; `None` when unknown.
    async fn favorites(&self) -> Option<HashSet<String>>;
    /// Archived session ids; `None` when no desktop is attached.
    async fn archived(&self) -> Option<HashSet<String>>;
    /// Last activity and title of the given stored sessions (missing ones left out).
    async fn activity(&self, ids: &[String]) -> HashMap<String, SessionActivity>;
    /// Running background shell jobs; an unreadable record is an `Err` (fail closed).
    async fn running_jobs(&self) -> Result<Vec<ShellJob>, ScmFailure>;
    /// A value that moves whenever a favorite or archive mark is written: an answer derived from the marks is current only at
    /// the value it was derived at.
    fn retention(&self) -> u64 {
        0
    }
}

#[derive(Clone, Debug, Default)]
pub struct SessionActivity {
    pub last_active_at: Option<i64>,
    pub title: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ShellJob {
    pub cwd: Option<String>,
    pub owner_session_id: Option<String>,
}

pub(crate) fn within(folder: &str, path: &str) -> bool {
    !path.is_empty() && mixdog_workspace::pathguard::is_within(Path::new(folder), Path::new(path))
}

pub(crate) struct JobsInUse {
    pub(crate) sessions: Arc<dyn SessionSource>,
    pub(crate) live: HashSet<String>,
    pub(crate) current_live: Arc<dyn Fn() -> HashSet<String> + Send + Sync>,
}

#[async_trait::async_trait]
impl InUse for JobsInUse {
    async fn in_use(&self, record: &WorktreeRecord) -> bool {
        let mut now = self.live.clone();
        now.extend((self.current_live)());
        // An unreadable job record fails closed: the worktree counts as in use.
        let Ok(jobs) = self.sessions.running_jobs().await else { return true };
        now.extend(jobs.iter().filter_map(|job| job.owner_session_id.clone()));
        record.owner_session_id.iter().chain(record.shared_session_ids.iter()).any(|id| now.contains(id))
            || jobs.iter().any(|job| job.cwd.as_deref().is_some_and(|cwd| within(&record.path, cwd)))
    }

    async fn folder_in_use(&self, record: &WorktreeRecord) -> bool {
        let Ok(jobs) = self.sessions.running_jobs().await else { return true };
        jobs.iter().any(|job| job_uses(job, record))
    }
}

/// Whether a running job works in the checkout; one whose folder is unknown counts for its session's.
fn job_uses(job: &ShellJob, record: &WorktreeRecord) -> bool {
    match job.cwd.as_deref() {
        Some(cwd) => within(&record.path, cwd),
        None => job.owner_session_id.is_some() && job.owner_session_id == record.owner_session_id,
    }
}

/// The count/age limits' selection for one pass (autoCleanup on only).
struct Limits {
    selected: Vec<Selected>,
    favorites: HashSet<String>,
    /// `off`, `applied` or `favorites-unknown`.
    state: &'static str,
}

/// The managed worktrees the idle limits choose from, in the order of their records.
struct Choice {
    rows: Vec<CleanupRow>,
    records: Vec<WorktreeRecord>,
    activity: HashMap<String, i64>,
    /// Those git was asked of, and whether the files were too. Every other row counts as clean and merged.
    looked: HashMap<String, bool>,
    /// The work earlier passes found was taken over where it still stands.
    recalled: bool,
}

/// What the user is told once per data directory of the removals nobody asked for, with how many worktrees it is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirstRemoval {
    /// They go at the next hourly pass.
    Coming(usize),
    /// A volume about to be full could not wait: they are gone.
    Done(usize),
}

/// What the idle rules of one pass read and how far they go.
struct IdlePass<'a> {
    sessions: &'a Arc<dyn SessionSource>,
    settings: &'a WorktreeSettings,
    options: &'a CleanupOptions,
    favorites: &'a HashSet<String>,
    retained: &'a HashSet<String>,
    /// The idle time that counts instead of the usual limits.
    idle_ms: Option<i64>,
    max_removals: usize,
}

impl IdlePass<'_> {
    fn select<'b>(&'b self, activity: &'b HashMap<String, i64>, max_removals: usize) -> SelectOptions<'b> {
        SelectOptions {
            now: self.options.now,
            activity,
            favorite_session_ids: self.favorites,
            potential: false,
            repo_common_dir: self.options.repo_common_dir.as_deref(),
            max_removals,
            idle_ms: self.idle_ms,
        }
    }

    /// Whether what earlier passes found is enough where nothing changed since: a person who asks, and a volume that runs out of
    /// space, get a look of their own.
    fn recalls(&self) -> bool {
        !self.options.explicit && self.idle_ms.is_none()
    }

    fn removal(&self, before: i64) -> AutoOptions {
        AutoOptions {
            in_use: Arc::new(JobsInUse { sessions: self.sessions.clone(), live: self.options.live.clone(), current_live: self.options.current_live.clone() }),
            preserve_branch: true,
            final_check_timeout: self.options.final_check_timeout.unwrap_or(FINAL_DIRTY_CHECK_TIMEOUT),
            idle: Some(Idle { before, sessions: self.sessions.clone() }),
            agreed: None,
        }
    }
}

async fn activity_of(sessions: &Arc<dyn SessionSource>, records: &[WorktreeRecord]) -> HashMap<String, i64> {
    let ids: Vec<String> = records.iter().flat_map(|r| r.owner_session_id.iter().chain(r.shared_session_ids.iter()).cloned()).collect();
    sessions.activity(&ids).await.into_iter().filter_map(|(id, a)| a.last_active_at.map(|at| (id, at))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_000 * DAY_MS;

    fn row(id: &str, created_days_ago: i64) -> CleanupRow {
        CleanupRow {
            id: id.into(),
            repo_common_dir: "/r/.git".into(),
            state: "ready".into(),
            created_at: NOW - created_days_ago * DAY_MS,
            ..Default::default()
        }
    }

    fn settings(max: u64, days: u64) -> WorktreeSettings {
        WorktreeSettings { auto_cleanup: true, max_worktrees: max, unused_days: days, ..WorktreeSettings::default() }
    }

    fn pick(rows: &[CleanupRow], s: &WorktreeSettings, potential: bool, scope: Option<&str>) -> Vec<(String, CleanupReason)> {
        let (activity, favorites) = (HashMap::new(), HashSet::new());
        let options = SelectOptions {
            now: NOW,
            activity: &activity,
            favorite_session_ids: &favorites,
            potential,
            repo_common_dir: scope,
            max_removals: 20,
            idle_ms: None,
        };
        select_worktree_cleanup(rows, s, &options).into_iter().map(|p| (p.id, p.reason)).collect()
    }

    #[test]
    fn off_selects_nothing_and_age_then_count_pick_oldest_first() {
        let rows = [row("a", 10), row("b", 5), row("c", 1)];
        let mut off = settings(1, 7);
        off.auto_cleanup = false;
        assert!(pick(&rows, &off, false, None).is_empty());
        // `a` is past 7 unused days; 3 managed against a max of 1 leaves an excess of 2.
        assert_eq!(pick(&rows, &settings(1, 7), false, None), [("a".to_owned(), CleanupReason::Age), ("b".to_owned(), CleanupReason::Count)]);
    }

    #[test]
    fn dirty_unmerged_used_shared_favorite_active_and_snapshot_rows_are_never_picked() {
        let mut dirty = row("dirty", 10);
        dirty.dirty = 1;
        let mut unmerged = row("unmerged", 10);
        unmerged.unmerged = 2;
        let mut used = row("used", 10);
        used.in_use = true;
        let mut shared = row("shared", 10);
        shared.shared_session_ids = vec!["s".into()];
        let mut favorite = row("favorite", 10);
        favorite.owner_session_id = Some("fav".into());
        let mut young = row("young", 0);
        young.created_at = NOW - 60_000;
        let mut written = row("written", 10);
        written.used_at = NOW - 60_000;
        let mut talking = row("talking", 10);
        talking.owner_session_id = Some("talk".into());
        let mut snapshot = row("snap", 10);
        snapshot.is_snapshot = true;
        let mut ok = row("ok", 10);
        ok.owner_session_id = Some("open".into());
        let rows = [dirty, unmerged, used, shared, favorite, young, written, talking, snapshot, ok];
        let (activity, favorites) = (HashMap::from([("talk".to_owned(), NOW - 60_000)]), HashSet::from(["fav".to_owned()]));
        let options = SelectOptions {
            now: NOW,
            activity: &activity,
            favorite_session_ids: &favorites,
            potential: false,
            repo_common_dir: None,
            max_removals: 20,
            idle_ms: Some(CLEANUP_MIN_AGE_MS),
        };
        // Over the count limit, past the age limit and short of space at once: still only the idle, clean one.
        let picked = select_worktree_cleanup(&rows, &settings(1, 1), &options);
        assert_eq!(picked.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["ok"]);
    }

    /// The limit in all: a day without a use, longest idle first, whatever repository; what holds work neither goes nor counts.
    #[test]
    fn above_the_limit_in_all_a_day_of_idleness_is_what_it_takes() {
        let hours = |id: &str, repo: &str, hours: i64| CleanupRow { repo_common_dir: repo.into(), created_at: NOW - hours * 60 * 60_000, ..row(id, 0) };
        let usual = WorktreeSettings::default();
        assert_eq!((usual.max_worktrees, usual.unused_days), (15, 30));
        let many = |count: i64, idle: i64| (0..count).map(|n| hours(&format!("w{n:02}"), "/r", idle + n)).collect::<Vec<_>>();
        assert!(pick(&many(15, 25), &usual, false, None).is_empty(), "no limit for one repository");
        assert!(pick(&many(20, 2), &usual, false, None).is_empty(), "none has been idle for a day");
        let over = many(17, 25);
        assert_eq!(pick(&over, &usual, false, None), [("w16".to_owned(), CleanupReason::Count), ("w15".to_owned(), CleanupReason::Count)]);
        let mut working = over.clone();
        working[0].dirty = 1;
        working[1].unmerged = u64::MAX;
        assert!(pick(&working, &usual, false, None).is_empty());
        // Turned off by a limit of 0.
        assert!(pick(&over, &settings(0, 0), false, None).is_empty());
    }

    #[test]
    fn a_scope_drops_other_repositories_before_the_cap_and_potential_uncaps() {
        let mut other = row("other", 20);
        other.repo_common_dir = "/x/.git".into();
        let rows = [other, row("mine", 10)];
        assert_eq!(pick(&rows, &settings(0, 1), false, Some("/r/.git/")).len(), 1);
        let many: Vec<CleanupRow> = (0..25).map(|i| row(&format!("w{i:02}"), 10)).collect();
        assert_eq!(pick(&many, &settings(0, 1), false, None).len(), CLEANUP_MAX_REMOVALS);
        assert_eq!(pick(&many, &settings(0, 1), true, None).len(), 25);
    }

    #[test]
    fn a_session_turn_after_creation_moves_a_rows_activity() {
        let mut r = row("a", 10);
        r.owner_session_id = Some("s".into());
        let activity = HashMap::from([("s".to_owned(), NOW - DAY_MS)]);
        assert_eq!(row_activity(&r, &activity), NOW - DAY_MS);
    }

    /// A folder holds what lies in it as the system compares paths: two that differ in case are one on Windows alone.
    #[test]
    fn a_folder_is_told_from_another_as_the_system_does() {
        assert!(within("/repo/Work", "/repo/Work/src") && within("/repo/Work/", "/repo/Work"));
        assert!(!within("/repo/Work", "/repo/Works") && !within("/repo/Work", ""));
        assert_eq!(within("/repo/Work", "/repo/work/src"), cfg!(windows));
        assert_eq!(within(r"C:\repo\Work", "c:/repo/work/src"), cfg!(windows));
    }
}

#[derive(Clone)]
pub struct CleanupOptions {
    pub live: HashSet<String>,
    pub repo_common_dir: Option<String>,
    /// The manual "Clean up now": independent of autoCleanup.
    pub explicit: bool,
    pub now: i64,
    pub settings: Option<WorktreeSettings>,
    pub current_live: Arc<dyn Fn() -> HashSet<String> + Send + Sync>,
    pub final_check_timeout: Option<std::time::Duration>,
    /// Told once per data directory, of its very first automatic removal.
    pub notice: Arc<dyn Fn(FirstRemoval) + Send + Sync>,
}
impl Default for CleanupOptions {
    fn default() -> Self {
        Self {
            live: HashSet::new(),
            repo_common_dir: None,
            explicit: false,
            now: now_ms(),
            settings: None,
            current_live: Arc::new(HashSet::new),
            final_check_timeout: None,
            notice: Arc::new(|_| {}),
        }
    }
}
use mixdog_rt::time::now_ms;
impl Worktrees {
    /// The managed worktrees as the policy sees them, by what their records, leases and conversations say: neither git nor
    /// their files are asked.
    async fn choice(&self, pass: &IdlePass<'_>, cancel: &CancellationToken) -> Result<Choice, ScmFailure> {
        let jobs = pass.sessions.running_jobs().await?;
        let records = self.all_records(cancel).await?;
        self.looked().keep_only(&records);
        let activity = activity_of(pass.sessions, &records).await;
        let mut rows = Vec::new();
        for record in &records {
            let lease = self.read_owner_lease(record, cancel).await?;
            let stamp = |key: &str| record.extra.get(key).and_then(Value::as_i64).unwrap_or(0);
            rows.push(CleanupRow {
                id: record.id.clone(),
                repo_common_dir: record.repo_common_dir.clone(),
                is_snapshot: is_snapshot(record),
                state: record.state.clone(),
                in_use: self.lease_holds(lease.as_ref()) || jobs.iter().any(|job| job_uses(job, record)),
                orphaned: !record.owner_session_id.as_ref().is_some_and(|id| pass.retained.contains(id)),
                owner_session_id: record.owner_session_id.clone(),
                shared_session_ids: record.shared_session_ids.clone(),
                created_at: record.created_at,
                used_at: lease.and_then(|lease| lease.claimed_at).unwrap_or(0).max(stamp("restoredAt")).max(self.looked().used_at(record)),
                pinned: is_pinned(record),
                ..CleanupRow::default()
            });
        }
        Ok(Choice { rows, records, activity, looked: HashMap::new(), recalled: !pass.recalls() })
    }

    /// The next worktree the idle limits take, with its place among the rows. Its age or the count chooses it, and only then git
    /// and its files are asked about it, unless work found by an earlier pass still stands; of the others git is asked for no more
    /// than it takes to know that too many hold no work.
    async fn next_idle(&self, pass: &IdlePass<'_>, choice: &mut Choice, cancel: &CancellationToken) -> Result<Option<(usize, Selected)>, ScmFailure> {
        loop {
            let select = pass.select(&choice.activity, 1);
            let Some(pick) = select_worktree_cleanup(&choice.rows, pass.settings, &select).pop() else { return Ok(None) };
            if !std::mem::replace(&mut choice.recalled, true) {
                for (at, dirty, unmerged) in self.work_that_stands(&choice.records, cancel).await? {
                    (choice.rows[at].dirty, choice.rows[at].unmerged) = (dirty, unmerged);
                }
                continue;
            }
            let before = pass.options.now - select.floor();
            let Some(at) = choice.rows.iter().position(|row| row.id == pick.id) else { return Ok(None) };
            let known = |row: &&CleanupRow| counts(row) && choice.looked.contains_key(&row.id);
            let look = if choice.looked.get(&pick.id) != Some(&true) {
                Some((at, Some(before)))
            } else if pick.reason == CleanupReason::Count && choice.rows.iter().filter(known).count() as u64 <= pass.settings.max_worktrees {
                choice.rows.iter().position(|row| counts(row) && !choice.looked.contains_key(&row.id)).map(|at| (at, None))
            } else {
                None
            };
            let Some((other, before)) = look else { return Ok(Some((at, pick))) };
            let id = choice.rows[other].id.clone();
            let Some(record) = choice.records.iter().find(|record| record.id == id) else { return Ok(None) };
            self.inspect_row(&mut choice.rows[other], record, before, cancel).await?;
            choice.looked.insert(id, before.is_some());
        }
    }

    /// A ready worktree's dirty and unmerged counts (`u64::MAX` both when they cannot be read: work
    /// to keep) and, when it has neither and `before` asks for it, the last use its files show.
    async fn inspect_row(&self, row: &mut CleanupRow, record: &WorktreeRecord, before: Option<i64>, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        #[cfg(test)]
        self.looks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let checked: Result<(u64, u64, i64), ScmFailure> = async {
            let mark = self.mark(record, cancel).await?;
            let local = self.automatic_keep_paths(record, false, cancel).await?;
            let mut dirty = (local.dirty.len() + local.ignored.len()) as u64;
            let unmerged = u64::from(self.merged_checkout(record, cancel).await?.is_none());
            let (mut nested, mut used) = (None, 0);
            if dirty == 0 && unmerged == 0 {
                if let Some(before) = before {
                    let found = self.survey_checkout(record, before, cancel).await?;
                    dirty = u64::from(found.nested.is_some() || found.unreadable.is_some());
                    (nested, used) = (found.nested, found.newest);
                }
                self.looked().found_no_work(record, used);
            }
            if let Some(mark) = mark.filter(|_| dirty > 0 || unmerged > 0) {
                self.remember_work(mark, (dirty, unmerged), local, nested, cancel).await?;
            }
            Ok((dirty, unmerged, used))
        }
        .await;
        match checked {
            Ok((dirty, unmerged, used)) => {
                (row.dirty, row.unmerged) = (dirty, unmerged);
                row.used_at = row.used_at.max(used);
            }
            Err(ScmFailure::Cancelled) => return Err(ScmFailure::Cancelled),
            Err(_) => (row.dirty, row.unmerged) = (u64::MAX, u64::MAX),
        }
        Ok(())
    }

    /// Removes what the idle limits choose, one at a time: what a removal takes or keeps decides the next choice, so one that
    /// stays (its files were used, something runs in it) never stands in for another.
    async fn reap_idle(&self, pass: &IdlePass<'_>, report: &mut ReconcileReport, cancel: &CancellationToken) -> Result<Vec<Selected>, ScmFailure> {
        let mut chosen = Vec::new();
        let mut choice = self.choice(pass, cancel).await?;
        let mut removed = 0;
        while removed < pass.max_removals {
            let Some((at, pick)) = self.next_idle(pass, &mut choice, cancel).await? else { break };
            let Some(mut record) = choice.records.iter().find(|record| record.id == pick.id).cloned() else { break };
            let outcome = self.remove_automatically(&mut record, &pass.removal(pick.before), cancel).await;
            chosen.push(pick);
            choice.rows[at].in_use = true;
            match outcome {
                Err(ScmFailure::Cancelled) => return Err(ScmFailure::Cancelled),
                Err(error) => report.errors.push(json!({ "id": record.id, "error": describe(&error) })),
                Ok(Auto::Kept(kept)) => {
                    if kept.reason.is_work() {
                        choice.rows[at].dirty = u64::MAX;
                    }
                    report.kept.push(kept.of(&record.id));
                }
                Ok(Auto::Removed(deletion)) => {
                    Self::report_deletion(report, &record, &deletion);
                    if deletion.removed {
                        choice.rows.remove(at);
                        removed += 1;
                    }
                }
            }
        }
        Ok(chosen)
    }

    /// Takes the reproducible folders of what stays because it holds work, once nothing used it for a week.
    async fn prune_idle(&self, pass: &IdlePass<'_>, report: &mut ReconcileReport, cancel: &CancellationToken) -> Result<Vec<Value>, ScmFailure> {
        let mut pruned = Vec::new();
        if pass.settings.unused_days == 0 {
            return Ok(pruned);
        }
        let before = pass.options.now - pass.idle_ms.unwrap_or(PRUNE_IDLE_MS);
        let scope = pass.options.repo_common_dir.as_deref().map(|dir| path_key(Path::new(dir)));
        let Choice { rows, records, activity, .. } = self.choice(pass, cancel).await?;
        for (row, record) in rows.iter().zip(&records) {
            if cancel.is_cancelled() {
                return Err(ScmFailure::Cancelled);
            }
            let elsewhere = scope.as_ref().is_some_and(|scope| path_key(Path::new(&row.repo_common_dir)) != *scope);
            let used_at = row_activity(row, &activity);
            if elsewhere || !pickable_when_clean(row, &pass.select(&activity, usize::MAX)) || used_at > before {
                continue;
            }
            let mark = self.mark(record, cancel).await?;
            if pass.recalls() && self.looked().rests(record, mark.as_ref(), used_at, before, pass.options.now) {
                continue;
            }
            match self.prune_reproducible(record, &pass.removal(before), cancel).await {
                Err(ScmFailure::Cancelled) => return Err(ScmFailure::Cancelled),
                Err(error) => report.errors.push(json!({ "id": record.id, "error": describe(&error) })),
                Ok(Pruned { folders, until }) => {
                    self.looked().found_rest(record, mark, used_at, until, pass.options.now);
                    if !folders.is_empty() {
                        pruned.push(json!({ "id": record.id, "folders": folders }));
                    }
                }
            }
        }
        Ok(pruned)
    }

    /// Deletes what earlier removals moved away and could not delete yet, naming what stays with what blocks it, and ends the
    /// restores that were interrupted.
    async fn finish_moved_away(&self, report: &mut ReconcileReport, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        for (folder, blocker) in self.sweep_trash(cancel).await? {
            let left = remnant("directory", Some(&folder.to_string_lossy()), Some(&blocker));
            let id = folder.file_name().unwrap_or_default().to_string_lossy();
            report.kept.push(json!({ "id": id, "reason": "deleting", "remaining": [left] }));
        }
        self.settle_attempts(cancel).await
    }

    /// When the notice before the first automatic removal on this data directory was given.
    async fn first_notice(&self, cancel: &CancellationToken) -> Result<Option<i64>, ScmFailure> {
        let file = self.data_dir().join(STORE_DIR).join(NOTICE_FILE);
        let text = on_lane(self.scm().lane, cancel, move || match std::fs::read_to_string(file) {
            Ok(text) => Ok(Some(text)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(ScmFailure::from(error)),
        })
        .await??;
        // A damaged one tells of no notice: it is given again.
        Ok(text.and_then(|text| serde_json::from_str::<Value>(&text).ok()?["noticedAt"].as_i64()))
    }

    /// Writes down that the notice was given at `at`.
    async fn note_first_notice(&self, at: i64, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let store = self.data_dir().join(STORE_DIR);
        let text = json!({ "noticedAt": at }).to_string();
        on_lane(self.scm().lane, cancel, move || std::fs::create_dir_all(&store).and_then(|()| std::fs::write(store.join(NOTICE_FILE), text))).await??;
        Ok(())
    }

    /// Tells it once, and writes down when.
    async fn give_notice(&self, options: &CleanupOptions, told: FirstRemoval, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let written = self.note_first_notice(options.now, cancel).await;
        (options.notice)(told);
        written
    }

    /// How many worktrees a pass removes: what the limits choose (`pass`, when they apply) and what `reconcile` gives up.
    async fn going(&self, pass: Option<&IdlePass<'_>>, options: &ReconcileOptions, cancel: &CancellationToken) -> Result<usize, ScmFailure> {
        let mut ids = HashSet::new();
        if let Some(pass) = pass {
            let mut choice = self.choice(pass, cancel).await?;
            while let Some((at, pick)) = self.next_idle(pass, &mut choice, cancel).await? {
                choice.rows.remove(at);
                ids.insert(pick.id);
            }
        }
        for record in self.all_records(cancel).await? {
            if self.assert_recovery_stores_clear(&record, cancel).await.is_err() {
                ids.remove(&record.id);
                continue;
            }
            let retained = record.owner_session_id.as_ref().is_some_and(|id| options.retained.contains(id));
            let open = record.owner_session_id.as_ref().is_some_and(|id| options.live.contains(id)) || self.lease_alive(&record, cancel).await?;
            let given_up = record.state == "ready" && !is_snapshot(&record) && !is_pinned(&record) && record.shared_session_ids.is_empty() && !open;
            if !given_up || ids.contains(&record.id) || !cleanup_wants(&record, retained, &options.rules) {
                continue;
            }
            match self.checkout_keep(&record, None, cancel).await {
                Err(ScmFailure::Cancelled) => return Err(ScmFailure::Cancelled),
                Ok(Judged { keep: None, .. }) => {
                    ids.insert(record.id);
                }
                _ => {}
            }
        }
        Ok(ids.len())
    }

    /// The limits as the preview reads them: which worktrees they could choose, nothing verified.
    async fn select_limit_cleanup(
        &self,
        sessions: &Arc<dyn SessionSource>,
        settings: &WorktreeSettings,
        retained: &HashSet<String>,
        options: &CleanupOptions,
        cancel: &CancellationToken,
    ) -> Result<Limits, ScmFailure> {
        let mut limits = Self::limits(sessions, settings).await;
        if limits.state == "applied" && (settings.max_worktrees > 0 || settings.unused_days > 0) {
            let pass = IdlePass { sessions, settings, options, favorites: &limits.favorites, retained, idle_ms: None, max_removals: usize::MAX };
            let Choice { rows, activity, .. } = self.choice(&pass, cancel).await?;
            limits.selected = select_worktree_cleanup(&rows, settings, &SelectOptions { potential: true, ..pass.select(&activity, usize::MAX) });
        }
        Ok(limits)
    }

    async fn limits(sessions: &Arc<dyn SessionSource>, settings: &WorktreeSettings) -> Limits {
        let (favorites, state) = if !settings.auto_cleanup {
            (HashSet::new(), "off")
        } else {
            sessions.favorites().await.map_or((HashSet::new(), "favorites-unknown"), |favorites| (favorites, "applied"))
        };
        Limits { selected: Vec::new(), favorites, state }
    }

    fn reconcile_options(
        &self,
        live: &HashSet<String>,
        retained: &HashSet<String>,
        settings: &WorktreeSettings,
        limits: &Limits,
        options: &CleanupOptions,
    ) -> ReconcileOptions {
        let mut reconcile = ReconcileOptions {
            live: live.clone(),
            retained: retained.clone(),
            repo_common_dir: options.repo_common_dir.clone(),
            ..ReconcileOptions::default()
        };
        if settings.auto_cleanup {
            reconcile.rules = CleanupRules {
                selected: limits.selected.iter().map(|s| s.id.clone()).collect(),
                favorites: limits.favorites.clone(),
                min_age_ms: CLEANUP_MIN_AGE_MS,
                now: options.now,
                cleanup_archived: settings.cleanup_archived && limits.state == "applied",
            };
        }
        reconcile
    }

    /// The live sessions, and those a running job counts as live: its own, and the owner of the checkout it runs in.
    async fn live_sessions(
        &self,
        sessions: &Arc<dyn SessionSource>,
        options: &CleanupOptions,
        cancel: &CancellationToken,
    ) -> Result<HashSet<String>, ScmFailure> {
        let jobs = sessions.running_jobs().await?;
        let mut live = options.live.clone();
        live.extend(jobs.iter().filter_map(|job| job.owner_session_id.clone()));
        if !jobs.is_empty() {
            let records = self.all_records(cancel).await?;
            live.extend(records.into_iter().filter(|record| jobs.iter().any(|job| job_uses(job, record))).filter_map(|record| record.owner_session_id));
        }
        Ok(live)
    }

    async fn settings_of(&self, options: &CleanupOptions) -> WorktreeSettings {
        match &options.settings {
            Some(settings) => settings.clone(),
            None => self.current_settings().await,
        }
    }

    /// Whether "Clean up now" could act on anything, without its git verification or any
    /// removal: registrations whose folder is gone, unretained or disposable worktrees,
    /// interrupted removals, and with autoCleanup on the limits and archive rules. A candidate
    /// may still be kept when the prune verifies it. `(ids, stale)`.
    pub async fn preview_worktree_cleanup(
        &self,
        sessions: &Arc<dyn SessionSource>,
        options: &CleanupOptions,
        cancel: &CancellationToken,
    ) -> Result<(Vec<String>, Vec<String>), ScmFailure> {
        // Candidates and stale registrations come only from the scoped repository's records, so a repository with none has
        // nothing to find: the stored-session listing and the marks scan below are never needed for it.
        if let Some(only) = options.repo_common_dir.as_deref().map(|dir| path_key(Path::new(dir))) {
            let any = self.all_records(cancel).await?.iter().any(|record| path_key(Path::new(&record.repo_common_dir)) == only);
            if !any {
                return Ok((Vec::new(), Vec::new()));
            }
        }
        let settings = self.settings_of(options).await;
        let retained = sessions.stored_session_ids().await?;
        let live = self.live_sessions(sessions, options, cancel).await?;
        let limits = self.select_limit_cleanup(sessions, &settings, &retained, options, cancel).await?;
        let reconcile = self.reconcile_options(&live, &retained, &settings, &limits, options);
        self.preview_cleanup(&reconcile, cancel).await
    }

    /// The automatic cleanup (daemon startup and the hourly pass), and with `explicit` the manual
    /// "Clean up now". Always the bookkeeping: the reconcile, what earlier removals left behind,
    /// and the retired worktrees of deleted conversations. With autoCleanup on (or `explicit`) the
    /// removal of clean, merged worktrees no stored session retains, and with autoCleanup on the
    /// archive rules, what the idle limits choose and the reproducible folders of what stays.
    /// Never removed: dirty or unmerged work, a folder something works in, a favorite's, one the
    /// user keeps, one used within the day, a shared one. Unknown favorites skip the limits
    /// (`limits: favorites-unknown`). The first automatic pass on a data directory that would
    /// remove any only says so; the removal waits for the next hourly one.
    pub async fn run_worktree_cleanup(
        &self,
        sessions: &Arc<dyn SessionSource>,
        options: &CleanupOptions,
        cancel: &CancellationToken,
    ) -> Result<Value, ScmFailure> {
        let settings = self.settings_of(options).await;
        let retained = sessions.stored_session_ids().await?;
        let mut left_behind = ReconcileReport::default();
        self.finish_moved_away(&mut left_behind, cancel).await?;
        self.forget_retired_of_deleted(&retained, options, &settings, cancel).await?;
        if !settings.auto_cleanup && !options.explicit {
            let reconcile =
                ReconcileOptions { live: options.live.clone(), retained, repo_common_dir: options.repo_common_dir.clone(), ..ReconcileOptions::default() };
            let mut report = self.reconcile(&reconcile, cancel).await?;
            report.kept.append(&mut left_behind.kept);
            let mut report = report.to_json();
            report["selected"] = json!([]);
            return Ok(report);
        }
        let live = self.live_sessions(sessions, options, cancel).await?;
        let limits = Self::limits(sessions, &settings).await;
        let mut reconcile = self.reconcile_options(&live, &retained, &settings, &limits, options);
        reconcile.preserve_branch = !settings.delete_branch;
        reconcile.max_removals = CLEANUP_MAX_REMOVALS;
        reconcile.in_use = Arc::new(JobsInUse { sessions: sessions.clone(), live: live.clone(), current_live: options.current_live.clone() });
        if let Some(timeout) = options.final_check_timeout {
            reconcile.final_check_timeout = timeout;
        }
        let pass = (limits.state == "applied").then_some(IdlePass {
            sessions,
            settings: &settings,
            options,
            favorites: &limits.favorites,
            retained: &retained,
            idle_ms: None,
            max_removals: CLEANUP_MAX_REMOVALS,
        });
        let waits = !options.explicit
            && match self.first_notice(cancel).await? {
                // The clock went back: how much of the wait is over is not known, so it begins again.
                Some(at) if options.now < at => {
                    self.note_first_notice(options.now, cancel).await?;
                    true
                }
                Some(at) => options.now - at < NOTICE_WAIT_MS,
                None => {
                    let going = self.going(pass.as_ref(), &reconcile, cancel).await?;
                    if going > 0 {
                        self.give_notice(options, FirstRemoval::Coming(going), cancel).await?;
                    }
                    going > 0
                }
            };
        reconcile.remove_orphans = !waits;
        let mut report = self.reconcile(&reconcile, cancel).await?;
        report.kept.append(&mut left_behind.kept);
        let (mut selected, mut pruned) = (Vec::new(), Vec::new());
        if let Some(pass) = pass.as_ref().filter(|_| !waits) {
            selected = self.reap_idle(pass, &mut report, cancel).await?;
            pruned = self.prune_idle(pass, &mut report, cancel).await?;
        }
        let mut report = report.to_json();
        report["selected"] = json!(
            selected
                .iter()
                .map(|s| json!({
                    "id": s.id,
                    "reason": if s.reason == CleanupReason::Age { "age" } else { "count" },
                    "lastActiveAt": s.last_active_at,
                }))
                .collect::<Vec<_>>()
        );
        report["reproducible"] = json!(pruned);
        report["limits"] = json!(limits.state);
        Ok(report)
    }

    /// Makes room on a volume that runs out of it: what the idle limits and the week of an
    /// unmerged worktree would free, after one hour without a use. The bytes freed. Off with
    /// autoCleanup, and like every pass nothing without the favorites. A volume about to be full
    /// cannot wait an hour: a first removal is done, and told then.
    pub async fn reclaim_idle_worktrees(
        &self,
        sessions: &Arc<dyn SessionSource>,
        options: &CleanupOptions,
        cancel: &CancellationToken,
    ) -> Result<u64, ScmFailure> {
        let settings = self.settings_of(options).await;
        let freed = self.freed_bytes();
        let mut report = ReconcileReport::default();
        self.finish_moved_away(&mut report, cancel).await?;
        let limits = Self::limits(sessions, &settings).await;
        if limits.state == "applied" {
            let retained = sessions.stored_session_ids().await?;
            let pass = IdlePass {
                sessions,
                settings: &settings,
                options,
                favorites: &limits.favorites,
                retained: &retained,
                idle_ms: Some(CLEANUP_MIN_AGE_MS),
                max_removals: usize::MAX,
            };
            // A pass stopped half way has freed what it freed.
            let done = async {
                let first = self.first_notice(cancel).await?.is_none();
                let reaped = self.reap_idle(&pass, &mut report, cancel).await;
                if first
                    && !report.removed.is_empty()
                    && let Err(error) = self.give_notice(options, FirstRemoval::Done(report.removed.len()), &CancellationToken::new()).await
                {
                    tracing::warn!("worktree space: the first notice was not written down: {error}");
                }
                reaped?;
                self.prune_idle(&pass, &mut report, cancel).await
            }
            .await;
            if let Err(error) = done
                && !matches!(error, ScmFailure::Cancelled)
            {
                tracing::warn!("worktree space: the pass stopped: {error}");
            }
        }
        for left in report.kept.iter().chain(&report.errors) {
            tracing::info!("worktree space: kept {left}");
        }
        Ok(self.freed_bytes() - freed)
    }

    /// After sessions were archived (or restored): with autoCleanup and cleanupArchived on, an
    /// archive marks their worktrees disposable (nothing is removed here); a restore always
    /// clears the mark.
    pub async fn set_archived_session_worktrees(&self, session_ids: &HashSet<String>, archived: bool, cancel: &CancellationToken) -> Result<Value, ScmFailure> {
        if archived {
            let settings = self.current_settings().await;
            if !settings.auto_cleanup {
                return Ok(json!({ "changed": [], "reason": "auto-cleanup-off" }));
            }
            if !settings.cleanup_archived {
                return Ok(json!({ "changed": [], "reason": "archive-cleanup-off" }));
            }
        }
        Ok(json!({ "changed": self.set_session_worktrees_disposable(session_ids, archived, cancel).await? }))
    }

    /// After a session was deleted: with autoCleanup on, its worktree is marked disposable and
    /// removed when clean and merged (dirty or unmerged work is kept, still disposable, for a
    /// later prune). Off: kept. Its branch stays unless deleteBranch is on. `None`: it had none.
    /// In this order: its shared references
    /// are forgotten, its read-only snapshots go whatever autoCleanup says (they never outlive
    /// their holder), what an idle cleanup kept to make its checkout again is dropped, and only
    /// then the owned worktree is handled.
    pub async fn cleanup_deleted_session_worktree(&self, session_id: &str, cancel: &CancellationToken) -> Result<Option<Value>, ScmFailure> {
        self.forget_shared_worktree_session(session_id, cancel).await?;
        self.remove_session_snapshots(session_id, cancel).await?;
        let settings = self.current_settings().await;
        self.forget_retired_of_session(session_id, settings.auto_cleanup && settings.delete_branch, cancel).await?;
        let Some(entry) =
            self.all_records(cancel).await?.into_iter().find(|r| r.owner_session_id.as_deref() == Some(session_id) && r.extra.get("kind").is_none())
        else {
            return Ok(None);
        };
        if !settings.auto_cleanup {
            return Ok(Some(json!({ "entryId": entry.id, "removed": false, "reason": "auto-cleanup-off" })));
        }
        if is_pinned(&entry) {
            return Ok(Some(json!({ "entryId": entry.id, "removed": false, "reason": "pinned" })));
        }
        if entry.state == "ready" {
            self.mark_disposable(&entry.id, true, cancel).await?;
        }
        let request = RemoveRequest { entry_id: entry.id.clone(), automatic: true, preserve_branch: !settings.delete_branch, ..RemoveRequest::default() };
        match self.remove_managed(request, cancel).await {
            Ok(mut result) => {
                result["entryId"] = json!(entry.id);
                Ok(Some(result))
            }
            Err(failure) => match failure.code() {
                Some(code @ ("WORKTREE_DIRTY" | "WORKTREE_BUSY_JOBS" | "WORKTREE_UNMERGED" | "WORKTREE_FILE_RECOVERY")) => {
                    Ok(Some(json!({ "entryId": entry.id, "removed": false, "reason": code })))
                }
                _ => Err(failure),
            },
        }
    }
}
