//! The cleanup policy: which managed worktrees an automatic pass removes, longest idle first
//! ([`select_worktree_cleanup`], pure), and the pass itself. A clean worktree whose branch is
//! merged goes once nothing used it for `unused_days`, or after a day while there are more of
//! them than the limit allows; use is what happened in its folder, never that the conversation which opened it goes on
//! elsewhere. A conversation that works in it keeps the branch and makes the checkout again when it goes on. One with work in it
//! goes by the same limits once that is saved ([`Worktrees::archive`]); where git cannot keep all of it, it stays whole, unless a
//! person who cleans up lets its reproducible folders go. The session layer supplies activity and favorites. The first removal on a data directory is announced and waits a day.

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
use crate::error::answered;
use crate::locks::path_key;
use crate::repo::on_lane;
use crate::worktree::housekeeping::remnant;
use crate::worktree::looked::Told;
use crate::worktree::manager::Worktrees;
use crate::worktree::manager::is_pinned;
use crate::worktree::manager::is_snapshot;
use crate::worktree::paths::folder_key;
use crate::worktree::paths::is_within;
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
use crate::worktree::removal::KeepReason;
use crate::worktree::removal::RemoveRequest;
use crate::worktree::settings::WorktreeSettings;

/// At most this many removals per pass and rule.
pub const CLEANUP_MAX_REMOVALS: usize = 20;
/// A person who cleans up frees the reproducible folders of a worktree that rested this long.
const PRUNE_IDLE_MS: i64 = 7 * DAY_MS;
/// A worktree used within this time is never cleaned up automatically, on a full volume neither.
const DAY_MS: i64 = 24 * 60 * 60_000;
const NOTICE_FILE: &str = "first-cleanup.json";
/// What the notice was about: a notice of an earlier rule told of fewer removals and counts as none.
const NOTICE_RULE: i64 = 3;

/// One managed worktree as the policy sees it (an inspected list row, `in_use` added).
#[derive(Clone, Debug, Default)]
pub struct CleanupRow {
    pub id: String,
    pub repo_common_dir: String,
    pub is_snapshot: bool,
    pub state: String,
    pub dirty: u64,
    pub unmerged: u64,
    /// Its uncommitted changes and unmerged commits can be saved, so they do not keep it.
    pub archivable: bool,
    pub in_use: bool,
    pub owner_session_id: Option<String>,
    pub shared_session_ids: Vec<String>,
    pub created_at: i64,
    /// The last use of its folder: its files, HEAD, its owner's claim, its restore, a session that works in it.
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

/// A row's last activity: the last use of its folder, else its creation.
pub fn row_activity(row: &CleanupRow) -> i64 {
    row.created_at.max(row.used_at).max(0)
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
        && options.now - row_activity(row) >= options.floor()
}

/// Whether the work in a worktree keeps it.
fn held(row: &CleanupRow) -> bool {
    (row.dirty > 0 || row.unmerged > 0) && !row.archivable
}

/// Whether a row counts towards the limit: one its work keeps does not, or it would make others go and stay itself.
fn counts(row: &CleanupRow) -> bool {
    !held(row) && !row.is_snapshot && row.state == "ready"
}

/// Ready branch worktrees that are clean and merged or can be saved, not in use, not kept by the user, not shared, not a favorite
/// session's and idle, chosen by the unused-days then the count limit, longest idle first.
pub fn select_worktree_cleanup(rows: &[CleanupRow], settings: &WorktreeSettings, options: &SelectOptions<'_>) -> Vec<Selected> {
    if !settings.auto_cleanup {
        return Vec::new();
    }
    let mut candidates: Vec<(&CleanupRow, i64)> =
        rows.iter().filter(|row| !held(row) && !row.orphaned && pickable_when_clean(row, options)).map(|row| (row, row_activity(row))).collect();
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
    /// Every stored session with where it works and when it last did. An unreadable store is an `Err`, as above.
    async fn places(&self) -> Result<Vec<SessionPlace>, ScmFailure>;
    /// Running background shell jobs; an unreadable record is an `Err` (fail closed).
    async fn running_jobs(&self) -> Result<Vec<ShellJob>, ScmFailure>;
    /// A value that moves whenever a favorite or archive mark is written: an answer derived from the marks is current only at
    /// the value it was derived at.
    fn retention(&self) -> u64 {
        0
    }
}

/// Where a stored session works: a conversation or a sub-agent.
#[derive(Clone, Debug, Default)]
pub struct SessionPlace {
    pub id: String,
    pub cwd: Option<String>,
    /// The managed worktree its workspace is bound to.
    pub worktree_id: Option<String>,
    pub last_active_at: i64,
    pub title: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ShellJob {
    pub cwd: Option<String>,
    pub owner_session_id: Option<String>,
}

pub(crate) fn within(folder: &str, path: &str) -> bool {
    !path.is_empty() && is_within(folder, path)
}

/// When a session that works in each checkout last did, by worktree id: one bound to it, or whose folder lies in it. The
/// conversation that only opened it for others works elsewhere.
pub(crate) fn worked_in<'a>(records: &'a [WorktreeRecord], places: &[SessionPlace]) -> HashMap<&'a str, i64> {
    let ids: HashSet<&str> = records.iter().map(|record| record.id.as_str()).collect();
    let folders: HashMap<String, &str> = records.iter().map(|record| (folder_key(&record.path), record.id.as_str())).collect();
    let mut worked: HashMap<&str, i64> = HashMap::new();
    for place in places {
        let bound = place.worktree_id.as_deref().and_then(|id| ids.get(id)).copied();
        let folder = place.cwd.as_deref().filter(|cwd| !cwd.is_empty()).map(folder_key);
        let around = |folder: &String| std::iter::successors(Some(folder.as_str()), |at| at.rsplit_once('/').map(|(up, _)| up)).find_map(|at| folders.get(at));
        for id in [bound, folder.as_ref().and_then(around).copied()].into_iter().flatten() {
            let last = worked.entry(id).or_insert(0);
            *last = (*last).max(place.last_active_at);
        }
    }
    worked
}

/// Whether the conversation that opened the checkout works in it; one nobody stored yet may.
pub(crate) fn owner_works_in(record: &WorktreeRecord, places: &[SessionPlace]) -> bool {
    let owner = places.iter().find(|place| Some(&place.id) == record.owner_session_id.as_ref());
    owner.is_none_or(|owner| !worked_in(std::slice::from_ref(record), std::slice::from_ref(owner)).is_empty())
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
    /// Those git was asked of, and whether the files were too. Every other row counts as clean and merged.
    looked: HashMap<String, bool>,
    /// The work earlier passes found was taken over where it still stands.
    recalled: bool,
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
    fn select(&self, max_removals: usize) -> SelectOptions<'_> {
        SelectOptions {
            now: self.options.now,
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
        !self.options.explicit && self.archives()
    }

    /// Whether what holds work goes too, once it is saved: on a volume that runs out of space there is no room for the copies that takes.
    fn archives(&self) -> bool {
        self.idle_ms.is_none()
    }

    fn removal(&self, before: i64) -> AutoOptions {
        let idle = Idle { before, sessions: self.sessions.clone() };
        AutoOptions {
            in_use: Arc::new(JobsInUse { sessions: self.sessions.clone(), live: self.options.live.clone(), current_live: self.options.current_live.clone() }),
            preserve_branch: true,
            final_check_timeout: self.options.final_check_timeout.unwrap_or(FINAL_DIRTY_CHECK_TIMEOUT),
            idle: Some(idle.clone()),
            cleanup: Some(idle),
            archive: self.archives(),
            ..AutoOptions::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::registry::test_record;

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
        let favorites = HashSet::new();
        let options = SelectOptions { now: NOW, favorite_session_ids: &favorites, potential, repo_common_dir: scope, max_removals: 20, idle_ms: None };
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
        let mut snapshot = row("snap", 10);
        snapshot.is_snapshot = true;
        let mut ok = row("ok", 10);
        ok.owner_session_id = Some("open".into());
        let rows = [dirty, unmerged, used, shared, favorite, young, written, snapshot, ok];
        let favorites = HashSet::from(["fav".to_owned()]);
        let options =
            SelectOptions { now: NOW, favorite_session_ids: &favorites, potential: false, repo_common_dir: None, max_removals: 20, idle_ms: Some(DAY_MS) };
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
        // What can be saved counts and goes like any other, by its age among them.
        working[0].archivable = true;
        assert_eq!(pick(&working, &usual, false, None), [("w16".to_owned(), CleanupReason::Count)]);
        working[0].created_at -= DAY_MS;
        assert_eq!(pick(&working, &usual, false, None), [("w00".to_owned(), CleanupReason::Count)]);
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

    /// Who is bound to a checkout or has its folder in it uses it; the conversation that opened it and works elsewhere does not.
    #[test]
    fn a_checkout_is_used_by_the_sessions_that_work_in_it_alone() {
        let record = |id: &str| WorktreeRecord { id: id.into(), owner_session_id: Some("lead".into()), ..test_record(&Path::new("/data/wt").join(id)) };
        let place = |id: &str, cwd: &str, bound: Option<&str>, at: i64| SessionPlace {
            id: id.into(),
            cwd: Some(cwd.into()),
            worktree_id: bound.map(str::to_owned),
            last_active_at: at,
            title: None,
        };
        let records = [record("one"), record("two"), record("three")];
        let places = [
            place("lead", "/repo", None, 90),
            place("agent", "/data/wt/one/src", None, 20),
            place("late", "/data/wt/one", None, 30),
            place("beside", "/data/wt/one-more", None, 80),
            place("bound", "/elsewhere", Some("two"), 40),
        ];
        assert_eq!(worked_in(&records, &places), HashMap::from([("one", 30), ("two", 40)]));
        assert!(!owner_works_in(&records[0], &places));
        assert!(owner_works_in(&records[0], &places[1..]), "one that is not stored may");
        assert!(owner_works_in(&records[1], &[place("lead", "/data/wt/two", Some("two"), 1)]));
    }

    /// A data directory behind a link: the records and the sessions name one checkout by its spelling or its real folder, either way
    /// round.
    #[test]
    fn a_checkout_behind_a_link_is_used_by_a_session_that_names_its_real_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (real, link) = (dir.path().join("real"), dir.path().join("link"));
        std::fs::create_dir_all(&real).unwrap();
        crate::golden_tests::link_dir(&real, &link);
        let real = mixdog_workspace::pathguard::canonical(&real).unwrap();
        let registry = crate::worktree::registry::Registry::new(&link);
        for (id, spelled) in [("linked", &link), ("real", &real)] {
            registry.put(WorktreeRecord { id: id.into(), ..test_record(&spelled.join(STORE_DIR).join(id)) }).unwrap();
        }
        let records: Vec<WorktreeRecord> = registry.read().unwrap().into_values().collect();
        let place = |spelled: &Path, id: &str, at: i64| {
            let cwd = spelled.join(STORE_DIR).join(id).join("src").to_string_lossy().into_owned();
            SessionPlace { id: "s".into(), cwd: Some(cwd), last_active_at: at, ..SessionPlace::default() }
        };
        let places = [place(&real, "linked", 10), place(&link, "real", 20)];
        assert_eq!(worked_in(&records, &places), HashMap::from([("linked", 10), ("real", 20)]));
        assert!(places.iter().zip(&records).all(|(place, record)| within(&record.path, place.cwd.as_deref().unwrap())));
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
    /// Tells the user how many worktrees the first automatic cleanup is about. Whether an app that shows it has it.
    pub notice: Arc<dyn Fn(usize) -> bool + Send + Sync>,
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
            notice: Arc::new(|_| false),
        }
    }
}
use mixdog_rt::time::now_ms;
impl Worktrees {
    /// `records` as the policy sees them, by what they, their leases, `jobs` and `places` say: neither git nor their files are asked.
    pub(crate) async fn cleanup_rows(
        &self,
        records: &[WorktreeRecord],
        retained: &HashSet<String>,
        jobs: &[ShellJob],
        places: &[SessionPlace],
        cancel: &CancellationToken,
    ) -> Result<Vec<CleanupRow>, ScmFailure> {
        self.looked().keep_only(records);
        let worked = worked_in(records, places);
        let mut rows = Vec::new();
        for record in records {
            let lease = self.read_owner_lease(record, cancel).await?;
            let restored = record.extra.get("restoredAt").and_then(Value::as_i64).unwrap_or(0);
            let worked = worked.get(record.id.as_str()).copied().unwrap_or(0);
            rows.push(CleanupRow {
                id: record.id.clone(),
                repo_common_dir: record.repo_common_dir.clone(),
                is_snapshot: is_snapshot(record),
                state: record.state.clone(),
                in_use: self.lease_holds(lease.as_ref()) || jobs.iter().any(|job| job_uses(job, record)),
                orphaned: !record.owner_session_id.as_ref().is_some_and(|id| retained.contains(id)),
                owner_session_id: record.owner_session_id.clone(),
                shared_session_ids: record.shared_session_ids.clone(),
                created_at: record.created_at,
                used_at: lease.and_then(|lease| lease.claimed_at).unwrap_or(0).max(restored).max(worked).max(self.looked().used_at(record)),
                pinned: is_pinned(record),
                ..CleanupRow::default()
            });
        }
        Ok(rows)
    }

    async fn choice(&self, pass: &IdlePass<'_>, cancel: &CancellationToken) -> Result<Choice, ScmFailure> {
        let jobs = pass.sessions.running_jobs().await?;
        let places = pass.sessions.places().await?;
        let records = self.all_records(cancel).await?;
        let rows = self.cleanup_rows(&records, pass.retained, &jobs, &places, cancel).await?;
        Ok(Choice { rows, records, looked: HashMap::new(), recalled: !pass.recalls() })
    }

    /// What the limits choose of the listed `rows`, the pass's cap aside. `None`: the favorites the choice depends on could not be
    /// read.
    pub(crate) async fn listed_choice(&self, sessions: &Arc<dyn SessionSource>, rows: &[CleanupRow], now: i64) -> Option<HashMap<String, CleanupReason>> {
        let settings = self.current_settings().await;
        if !settings.auto_cleanup {
            return Some(HashMap::new());
        }
        let favorites = sessions.favorites().await?;
        let options = SelectOptions { now, favorite_session_ids: &favorites, potential: false, repo_common_dir: None, max_removals: usize::MAX, idle_ms: None };
        Some(select_worktree_cleanup(rows, &settings, &options).into_iter().map(|picked| (picked.id, picked.reason)).collect())
    }

    /// The next worktree the idle limits take, with its place among the rows. Its age or the count chooses it, and only then git
    /// and its files are asked about it, unless work found by an earlier pass still stands; of the others git is asked for no more
    /// than it takes to know that too many hold no work.
    async fn next_idle(&self, pass: &IdlePass<'_>, choice: &mut Choice, cancel: &CancellationToken) -> Result<Option<(usize, Selected)>, ScmFailure> {
        loop {
            let select = pass.select(1);
            let Some(pick) = select_worktree_cleanup(&choice.rows, pass.settings, &select).pop() else { return Ok(None) };
            if !std::mem::replace(&mut choice.recalled, true) {
                for (at, told) in self.work_that_stands(&choice.records, cancel).await? {
                    let row = &mut choice.rows[at];
                    (row.dirty, row.unmerged, row.archivable) = (told.dirty, told.unmerged, told.archivable);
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
            self.inspect_row(&mut choice.rows[other], record, before, pass.archives(), cancel).await?;
            choice.looked.insert(id, before.is_some());
        }
    }

    /// A ready worktree's dirty and unmerged counts (`u64::MAX` both when they cannot be read: work
    /// to keep), with `archives` whether its work can be saved, and, when nothing keeps it and `before` asks for it, the last use
    /// its files show.
    async fn inspect_row(
        &self,
        row: &mut CleanupRow,
        record: &WorktreeRecord,
        before: Option<i64>,
        archives: bool,
        cancel: &CancellationToken,
    ) -> Result<(), ScmFailure> {
        #[cfg(test)]
        self.looks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let checked: Result<(Told, i64), ScmFailure> = async {
            let mark = self.mark(record, cancel).await?;
            let local = self.automatic_keep_paths(record, false, cancel).await?;
            let mut dirty = local.held();
            let unmerged = u64::from(self.merged_checkout(record, cancel).await?.is_none());
            let (mut nested, mut used, mut archivable) = (None, 0, false);
            if (dirty > 0 || unmerged > 0) && archives {
                let (at, fit) = self.archivable(record, &local, before, cancel).await?;
                // A use says nothing of the work: once that is long ago it can be saved.
                (used, archivable) = (at, fit.map_or_else(|keep| keep.reason == KeepReason::Active, |_| true));
                self.looked().found_use(record, used);
            } else if dirty == 0 && unmerged == 0 {
                if let Some(before) = before {
                    let found = self.survey_checkout(record, before, cancel).await?;
                    dirty = u64::from(found.nested.is_some() || found.unreadable.is_some());
                    (nested, used) = (found.nested, found.newest);
                }
                self.looked().found_no_work(record, used);
            }
            let told = Told { dirty, unmerged, archivable };
            // A look that does not ask whether the work can be saved has no answer to that to remember.
            if let Some(mark) = mark.filter(|_| (dirty > 0 || unmerged > 0) && archives) {
                self.remember_work(mark, told, local, nested, cancel).await?;
            }
            Ok((told, used))
        }
        .await;
        match checked {
            Ok((told, used)) => {
                (row.dirty, row.unmerged, row.archivable) = (told.dirty, told.unmerged, told.archivable);
                row.used_at = row.used_at.max(used);
            }
            Err(error) if error.is_unanswered() => return Err(error),
            Err(_) => (row.dirty, row.unmerged, row.archivable) = (u64::MAX, u64::MAX, false),
        }
        Ok(())
    }

    /// Removes what the idle limits choose, one at a time: what a removal takes or keeps decides the next choice, so one that
    /// stays (its files were used, something runs in it) never stands in for another. On a volume that runs out of space no more go
    /// than it takes.
    async fn reap_idle(&self, pass: &IdlePass<'_>, report: &mut ReconcileReport, cancel: &CancellationToken) -> Result<Vec<Selected>, ScmFailure> {
        let for_space = pass.idle_ms.is_some();
        let mut chosen = Vec::new();
        let mut choice = self.choice(pass, cancel).await?;
        let mut removed = 0;
        while removed < pass.max_removals {
            if for_space && !self.needs_room(cancel).await? {
                break;
            }
            let Some((at, pick)) = self.next_idle(pass, &mut choice, cancel).await? else { break };
            let Some(mut record) = choice.records.iter().find(|record| record.id == pick.id).cloned() else { break };
            let outcome = self.remove_automatically(&mut record, &pass.removal(pick.before), cancel).await;
            chosen.push(pick);
            choice.rows[at].in_use = true;
            match outcome {
                Err(error) if error.is_unanswered() => return Err(error),
                Err(error) => report.errors.push(json!({ "id": record.id, "error": describe(&error) })),
                Ok(Auto::Kept(kept)) => {
                    if kept.reason.is_work() {
                        (choice.rows[at].dirty, choice.rows[at].archivable) = (u64::MAX, false);
                    }
                    report.undecided |= kept.reason == KeepReason::Busy;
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

    /// Ends the automatic removals an earlier pass decided and could not finish: until then their worktrees are none of those to
    /// choose from.
    async fn settle_decided(&self, report: &mut ReconcileReport, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        for mut record in self.all_records(cancel).await? {
            if !Self::is_automatic(&record) || !record.shared_session_ids.is_empty() {
                continue;
            }
            let settled = async {
                let opened = self.scm().open(Path::new(&record.project_path), cancel).await?;
                let _lock = opened.lock_repository().await?;
                self.settle_automatic(&mut record, cancel).await
            };
            match settled.await {
                Err(error) if error.is_unanswered() => return Err(error),
                Err(error) => report.errors.push(json!({ "id": record.id, "error": describe(&error) })),
                Ok(Some(deletion)) => Self::report_deletion(report, &record, &deletion),
                Ok(None) => report.kept.push(json!({ "id": record.id, "reason": "in-use" })),
            }
        }
        Ok(())
    }

    /// Takes the reproducible folders of what stays, once nothing used it for a week.
    async fn prune_idle(&self, pass: &IdlePass<'_>, report: &mut ReconcileReport, cancel: &CancellationToken) -> Result<Vec<Value>, ScmFailure> {
        let mut pruned = Vec::new();
        if pass.settings.unused_days == 0 {
            return Ok(pruned);
        }
        let before = pass.options.now - PRUNE_IDLE_MS;
        let scope = pass.options.repo_common_dir.as_deref().map(|dir| path_key(Path::new(dir)));
        let Choice { rows, records, .. } = self.choice(pass, cancel).await?;
        for (row, record) in rows.iter().zip(&records) {
            if cancel.is_cancelled() {
                return Err(ScmFailure::Cancelled);
            }
            let elsewhere = scope.as_ref().is_some_and(|scope| path_key(Path::new(&row.repo_common_dir)) != *scope);
            if elsewhere || !pickable_when_clean(row, &pass.select(usize::MAX)) || row_activity(row) > before {
                continue;
            }
            match self.prune_reproducible(record, &pass.removal(before), cancel).await {
                Err(error) if error.is_unanswered() => return Err(error),
                Err(error) => report.errors.push(json!({ "id": record.id, "error": describe(&error) })),
                Ok(folders) if folders.is_empty() => {}
                Ok(folders) => pruned.push(json!({ "id": record.id, "folders": folders })),
            }
        }
        Ok(pruned)
    }

    /// Whether the volume of the data folder is still short of room once the deletions under way have ended. One that cannot be read
    /// is.
    async fn needs_room(&self, cancel: &CancellationToken) -> Result<bool, ScmFailure> {
        self.deletions_end(cancel).await?;
        let data = self.data_dir().to_path_buf();
        let space = on_lane(self.scm().lane, cancel, move || mixdog_fsio::space::volume_space(&mixdog_fsio::Unlaned, &data)).await?;
        Ok(space.is_none_or(|space| space.low(true)))
    }

    /// Deletes what earlier removals moved away and could not delete yet, naming what stays with what blocks it, and ends the
    /// archives and restores that were interrupted. A folder that was set apart is named as long as it is there.
    async fn finish_moved_away(&self, report: &mut ReconcileReport, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let mut told = |folder: &Path, reason: &str, blocker: &str| {
            let left = remnant("directory", Some(&folder.to_string_lossy()), Some(blocker));
            let id = folder.file_name().unwrap_or_default().to_string_lossy();
            report.kept.push(json!({ "id": id, "reason": reason, "remaining": [left] }));
        };
        for (folder, blocker) in self.sweep_trash(cancel).await?.into_iter().chain(self.settle_archives(cancel).await?) {
            told(&folder, "deleting", &blocker);
        }
        for folder in self.folders_apart(cancel).await? {
            told(&folder, "incomplete", "it changed after its worktree was saved; Mixdog does not delete it");
        }
        self.settle_attempts(cancel).await
    }

    /// When an app got the notice before the first automatic removal on this data directory.
    async fn first_notice(&self, cancel: &CancellationToken) -> Result<Option<i64>, ScmFailure> {
        let file = self.data_dir().join(STORE_DIR).join(NOTICE_FILE);
        let text = on_lane(self.scm().lane, cancel, move || match std::fs::read_to_string(file) {
            Ok(text) => Ok(Some(text)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(ScmFailure::from(error)),
        })
        .await??;
        // A damaged one tells of no notice.
        let told = text.and_then(|text| serde_json::from_str::<Value>(&text).ok()).filter(|told| told["rule"] == NOTICE_RULE);
        Ok(told.and_then(|told| told["toldAt"].as_i64()))
    }

    /// Writes down that an app got the notice at `at`.
    async fn note_first_notice(&self, at: i64, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let store = self.data_dir().join(STORE_DIR);
        let text = json!({ "toldAt": at, "rule": NOTICE_RULE }).to_string();
        on_lane(self.scm().lane, cancel, move || std::fs::create_dir_all(&store).and_then(|()| std::fs::write(store.join(NOTICE_FILE), text))).await??;
        Ok(())
    }

    /// Whether no worktree goes yet: until a day after an app got the notice, which is given here once something would go. A clock
    /// set back only adds to that day.
    async fn waits(
        &self,
        options: &CleanupOptions,
        pass: Option<&IdlePass<'_>>,
        reconcile: Option<&ReconcileOptions>,
        cancel: &CancellationToken,
    ) -> Result<bool, ScmFailure> {
        if let Some(at) = self.first_notice(cancel).await? {
            return Ok(options.now.saturating_sub(at) < DAY_MS);
        }
        let going = self.going(pass, reconcile, usize::MAX, cancel).await?.len();
        if going > 0 && (options.notice)(going) {
            // The look before it can have taken minutes.
            self.note_first_notice(options.now.max(now_ms()), cancel).await?;
        }
        Ok(true)
    }

    /// The worktrees a pass removes: what the limits choose (`pass`, when they apply) and what `reconcile` gives up, at most `cap`
    /// by each.
    async fn going(
        &self,
        pass: Option<&IdlePass<'_>>,
        options: Option<&ReconcileOptions>,
        cap: usize,
        cancel: &CancellationToken,
    ) -> Result<HashSet<String>, ScmFailure> {
        let mut ids = HashSet::new();
        if let Some(pass) = pass {
            let mut choice = self.choice(pass, cancel).await?;
            while ids.len() < cap
                && let Some((at, pick)) = self.next_idle(pass, &mut choice, cancel).await?
            {
                choice.rows.remove(at);
                ids.insert(pick.id);
            }
        }
        let mut given = 0;
        for record in self.all_records(cancel).await? {
            if answered(self.assert_recovery_stores_clear(&record, cancel).await)?.is_none() {
                ids.remove(&record.id);
                continue;
            }
            let Some(options) = options.filter(|_| given < cap) else { continue };
            let elsewhere = options.repo_common_dir.as_deref().is_some_and(|dir| path_key(Path::new(dir)) != path_key(Path::new(&record.repo_common_dir)));
            let retained = record.owner_session_id.as_ref().is_some_and(|id| options.retained.contains(id));
            let open = record.owner_session_id.as_ref().is_some_and(|id| options.live.contains(id)) || self.lease_alive(&record, cancel).await?;
            let given_up =
                !elsewhere && record.state == "ready" && !is_snapshot(&record) && !is_pinned(&record) && record.shared_session_ids.is_empty() && !open;
            if !given_up || ids.contains(&record.id) || !cleanup_wants(&record, retained, &options.rules) {
                continue;
            }
            let rules = AutoOptions { cleanup: options.idle.clone(), ..AutoOptions::default() };
            let goes = async {
                let judged = self.checkout_keep(&record, &rules, cancel).await?;
                if let Some(idle) = options.idle.as_ref().filter(|_| retained && judged.keep.as_ref().is_none_or(|keep| keep.reason.is_work()))
                    && (judged.keep.is_some() || self.merged_checkout(&record, cancel).await?.is_none())
                {
                    let local = self.automatic_keep_paths(&record, false, cancel).await?;
                    return Ok(self.archivable(&record, &local, Some(idle.before), cancel).await?.1.is_ok());
                }
                Ok::<_, ScmFailure>(
                    judged.keep.is_none()
                        && self.unfit(&record, &rules, judged.ignored, cancel).await?.is_none()
                        && (!retained || self.merged_checkout(&record, cancel).await?.is_some()),
                )
            };
            match goes.await {
                Err(error) if error.is_unanswered() => return Err(error),
                Ok(true) => {
                    ids.insert(record.id);
                    given += 1;
                }
                _ => {}
            }
        }
        Ok(ids)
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
            let Choice { rows, .. } = self.choice(&pass, cancel).await?;
            limits.selected = select_worktree_cleanup(&rows, settings, &SelectOptions { potential: true, ..pass.select(usize::MAX) });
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
        sessions: &Arc<dyn SessionSource>,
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
            idle: Some(Idle { before: options.now - DAY_MS, sessions: sessions.clone() }),
            ..ReconcileOptions::default()
        };
        if settings.auto_cleanup {
            reconcile.rules = CleanupRules {
                selected: limits.selected.iter().map(|s| s.id.clone()).collect(),
                favorites: limits.favorites.clone(),
                min_age_ms: DAY_MS,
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
        let reconcile = self.reconcile_options(sessions, &live, &retained, &settings, &limits, options);
        self.preview_cleanup(&reconcile, cancel).await
    }

    /// The worktrees [`Self::run_worktree_cleanup`] with the same options would remove, each looked at as it looks at them; nothing
    /// changes. One something works in when the pass gets to it still stays.
    pub async fn plan_worktree_cleanup(
        &self,
        sessions: &Arc<dyn SessionSource>,
        options: &CleanupOptions,
        cancel: &CancellationToken,
    ) -> Result<HashSet<String>, ScmFailure> {
        let settings = self.settings_of(options).await;
        if !settings.auto_cleanup && !options.explicit {
            return Ok(HashSet::new());
        }
        let retained = sessions.stored_session_ids().await?;
        let live = self.live_sessions(sessions, options, cancel).await?;
        let limits = Self::limits(sessions, &settings).await;
        let reconcile = self.reconcile_options(sessions, &live, &retained, &settings, &limits, options);
        let pass = Self::usual_pass(sessions, &settings, &limits, &retained, options);
        self.going(pass.as_ref(), Some(&reconcile), CLEANUP_MAX_REMOVALS, cancel).await
    }

    /// What the idle limits take in a usual pass; `None` while they do not apply.
    fn usual_pass<'a>(
        sessions: &'a Arc<dyn SessionSource>,
        settings: &'a WorktreeSettings,
        limits: &'a Limits,
        retained: &'a HashSet<String>,
        options: &'a CleanupOptions,
    ) -> Option<IdlePass<'a>> {
        (limits.state == "applied").then_some(IdlePass {
            sessions,
            settings,
            options,
            favorites: &limits.favorites,
            retained,
            idle_ms: None,
            max_removals: CLEANUP_MAX_REMOVALS,
        })
    }

    /// The automatic cleanup (daemon startup and the hourly pass), and with `explicit` the manual
    /// "Clean up now". Always the bookkeeping: the reconcile, what earlier removals left behind,
    /// and the retired worktrees of deleted conversations. With autoCleanup on (or `explicit`) the
    /// removal of clean, merged worktrees no stored session retains, and with autoCleanup on the
    /// archive rules and what the idle limits choose, work in it saved first; with both also the reproducible folders of what stays.
    /// Never removed: work git cannot keep all of, or that no conversation is kept for, a folder something works in, a favorite's, one the
    /// user keeps, one used within the day, a shared one. Unknown favorites skip the limits
    /// (`limits: favorites-unknown`). The first automatic pass on a data directory that would
    /// remove any only says so, and none goes before a day has passed over that.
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
        let mut reconcile = self.reconcile_options(sessions, &live, &retained, &settings, &limits, options);
        reconcile.preserve_branch = !settings.delete_branch;
        reconcile.max_removals = CLEANUP_MAX_REMOVALS;
        reconcile.in_use = Arc::new(JobsInUse { sessions: sessions.clone(), live: live.clone(), current_live: options.current_live.clone() });
        if let Some(timeout) = options.final_check_timeout {
            reconcile.final_check_timeout = timeout;
        }
        let pass = Self::usual_pass(sessions, &settings, &limits, &retained, options);
        let waits = !options.explicit && self.waits(options, pass.as_ref(), Some(&reconcile), cancel).await?;
        reconcile.remove_orphans = !waits;
        let mut report = self.reconcile(&reconcile, cancel).await?;
        report.kept.append(&mut left_behind.kept);
        let (mut selected, mut pruned) = (Vec::new(), Vec::new());
        if let Some(pass) = pass.as_ref().filter(|_| !waits) {
            selected = self.reap_idle(pass, &mut report, cancel).await?;
            if options.explicit {
                pruned = self.prune_idle(pass, &mut report, cancel).await?;
            }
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

    /// Makes room on a volume that runs out of it: first what is being deleted already, then as much as it still takes of what the
    /// idle limits would take, after a day without a use. The bytes freed; an error when nothing was and something could not be told.
    /// Off with autoCleanup, and like every pass nothing without the favorites nor before the first notice's day.
    pub async fn reclaim_idle_worktrees(
        &self,
        sessions: &Arc<dyn SessionSource>,
        options: &CleanupOptions,
        cancel: &CancellationToken,
    ) -> Result<u64, ScmFailure> {
        let settings = self.settings_of(options).await;
        let freed = self.freed_bytes();
        let mut report = ReconcileReport::default();
        self.deletions_end(cancel).await?;
        self.finish_moved_away(&mut report, cancel).await?;
        let limits = Self::limits(sessions, &settings).await;
        let mut untold = (limits.state == "favorites-unknown").then(|| ScmFailure::git("which worktrees are to stay could not be read"));
        if limits.state == "applied" {
            // A pass stopped half way has freed what it freed.
            let done: Result<(), ScmFailure> = async {
                if !self.needs_room(cancel).await? {
                    return Ok(());
                }
                let retained = sessions.stored_session_ids().await?;
                let pass = IdlePass {
                    sessions,
                    settings: &settings,
                    options,
                    favorites: &limits.favorites,
                    retained: &retained,
                    idle_ms: Some(DAY_MS),
                    max_removals: usize::MAX,
                };
                if !self.waits(options, Some(&pass), None, cancel).await? {
                    self.settle_decided(&mut report, cancel).await?;
                    self.reap_idle(&pass, &mut report, cancel).await?;
                }
                Ok(())
            }
            .await;
            untold = done.err().or_else(|| report.undecided.then(|| ScmFailure::git("a worktree could not be judged in time")));
        }
        for left in report.kept.iter().chain(&report.errors) {
            tracing::info!("worktree space: kept {left}");
        }
        // The room is there once the files are gone. A caller that stops waiting is told what went so far.
        let ended = self.deletions_end(cancel).await;
        let freed = self.freed_bytes() - freed;
        match untold.or(ended.err()) {
            Some(untold) if freed == 0 => Err(untold),
            Some(untold) => {
                tracing::warn!("worktree space: the pass stopped: {untold}");
                Ok(freed)
            }
            None => Ok(freed),
        }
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
