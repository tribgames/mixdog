//! The managed-worktree list (Node `manager.mjs` `listManagedWorktrees` and `maintenance.mjs`
//! `listWorktreesWithRetention`): every registry record with who keeps it, and for the
//! Settings → Worktrees list its dirty/unmerged counts, folder size, owner title, archive flag,
//! last activity and the reason the automatic cleanup would take it.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::error::ScmFailure;
use crate::error::answered;
use crate::repo::on_lane;
use crate::worktree::errors;
use crate::worktree::housekeeping::repo_cwd;
use crate::worktree::include::covered_by_includes;
use crate::worktree::maintenance::CleanupReason;
use crate::worktree::maintenance::SessionPlace;
use crate::worktree::maintenance::SessionSource;
use crate::worktree::maintenance::row_activity;
use crate::worktree::manager::Worktrees;
use crate::worktree::manager::entry_json;
use crate::worktree::manager::is_pinned;
use crate::worktree::manager::is_snapshot;
use crate::worktree::measure::stamp_of_work;
use crate::worktree::registry::Retired;
use crate::worktree::registry::WorktreeRecord;

/// The `state` of a listed worktree whose checkout the cleanup took and that is made again when its conversation goes on.
pub const RETIRED: &str = "retired";

/// A retired worktree as a row of the list: no folder, so nothing to measure, and only what was saved with it to count.
fn retired_row(entry: &Retired, live: &HashSet<String>, retained: &HashSet<String>) -> Value {
    let owned_by = |sessions: &HashSet<String>| entry.record.owner_session_id.as_ref().is_some_and(|id| sessions.contains(id));
    let mut row = entry_json(&entry.record);
    for (key, value) in [
        ("state", json!(RETIRED)),
        ("branch", json!(entry.branch)),
        ("retiredAt", json!(entry.retired_at)),
        ("sharedSessionIds", json!([])),
        ("retained", json!(owned_by(retained))),
        ("ownerLive", json!(owned_by(live))),
        ("removable", json!(false)),
        ("dirty", json!(entry.saved.as_ref().map_or(0, |saved| saved.dirty))),
        ("ignored", json!(0)),
        ("unmerged", json!(entry.saved.as_ref().map_or(0, |saved| saved.unmerged))),
        ("sizeBytes", json!(0)),
        ("sizeComplete", json!(true)),
        ("pinned", json!(is_pinned(&entry.record))),
    ] {
        row[key] = value;
    }
    row
}

fn text(row: &Value, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// How many files of a kind the question before a deletion names.
const NAMED: usize = 5;

/// What the rows of a list tell of the checkouts themselves.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Inspect {
    Nothing,
    Counts,
    /// The counts, and `stamp`: what the work counted is like, told without reading any of it.
    Listed,
    /// Also `work`, the stamp a loss is agreed to by ([`Worktrees::remove_chosen`]), `null` where part of it cannot be told, and the
    /// first of what `dirty` counts by name: include items as `copies`, the rest as `files`.
    Chosen,
}

impl Worktrees {
    /// The records a list shows: one whose removal is decided and whose folder is gone is no worktree any more, whatever of its
    /// removal the next pass still has to end.
    async fn shown_records(&self, cancel: &CancellationToken) -> Result<Vec<WorktreeRecord>, ScmFailure> {
        let ended = |record: &WorktreeRecord| record.state == "deleting" && self.is_gone(Path::new(&record.path));
        Ok(self.all_records(cancel).await?.into_iter().filter(|record| !ended(record)).collect())
    }

    /// Every managed worktree with who keeps it: `retained` (its session is in `retained`),
    /// `ownerLive`, and `removable`. `inspect` adds, for a ready branch worktree, `dirty`,
    /// `ignored` and `unmerged` (`null` when unreadable); `size` adds `sizeBytes` and
    /// `sizeComplete`.
    pub async fn list_managed(
        &self,
        live: &HashSet<String>,
        retained: &HashSet<String>,
        inspect: bool,
        size: bool,
        cancel: &CancellationToken,
    ) -> Result<Vec<Value>, ScmFailure> {
        let inspect = if inspect { Inspect::Counts } else { Inspect::Nothing };
        let rows = self.rows_of(&self.all_records(cancel).await?, live, retained, None, inspect, size, cancel).await?;
        Ok(rows.into_iter().map(|(row, _)| row).collect())
    }

    /// The inspected rows of [`Self::list_managed`], of entry `only` alone where one is named, with `stamp`, what its work is like
    /// (and with `chosen` the stamp of the `work` itself, for the question before a deletion), and every reason to keep one:
    /// `pinned`, `favorite` (a conversation that keeps it is one, or which are cannot be told), and `decided`: its deletion was
    /// decided and nothing came into it since.
    pub async fn inspected(
        &self,
        only: Option<&str>,
        chosen: bool,
        sessions: &Arc<dyn SessionSource>,
        live: &HashSet<String>,
        cancel: &CancellationToken,
    ) -> Result<Vec<Value>, ScmFailure> {
        let retained = sessions.stored_session_ids().await?;
        let favorites = sessions.favorites().await;
        let records = match only {
            Some(id) => self.record(cancel, id).await?.into_iter().collect(),
            None => self.shown_records(cancel).await?,
        };
        let places = sessions.places().await?;
        let mut rows = self.rows_of(&records, live, &retained, Some(&places), if chosen { Inspect::Chosen } else { Inspect::Listed }, false, cancel).await?;
        for (record, (row, _)) in records.iter().zip(&mut rows) {
            let decided = record.state == "deleting"
                && !Self::is_automatic(record)
                && answered(self.worked_in_since(record, cancel).await)?.is_some_and(|worked_in| !worked_in);
            let mut sessions = record.owner_session_id.iter().chain(&record.shared_session_ids);
            row["pinned"] = json!(is_pinned(record));
            row["favorite"] = json!(favorites.as_ref().is_none_or(|favorites| sessions.any(|id| favorites.contains(id))));
            row["decided"] = json!(decided);
        }
        Ok(rows.into_iter().map(|(row, _)| row).collect())
    }

    /// With `places` a conversation that works elsewhere does not have the worktree open (`ownerLive`). Beside each inspected row how
    /// much in it keeps it from the cleanup.
    #[expect(clippy::too_many_arguments, reason = "who keeps the worktrees, as the session layer tells it, and what to read of them")]
    async fn rows_of(
        &self,
        records: &[WorktreeRecord],
        live: &HashSet<String>,
        retained: &HashSet<String>,
        places: Option<&[SessionPlace]>,
        inspect: Inspect,
        size: bool,
        cancel: &CancellationToken,
    ) -> Result<Vec<(Value, u64)>, ScmFailure> {
        let mut rows = Vec::new();
        for stored in records {
            let mut record = stored.clone();
            record.branch = self.checked_out_branch_of(&record, cancel).await?;
            let (mut owner_live, is_retained, removable) = self.retention_of(&record, live, retained, cancel).await?;
            if let Some(places) = places.filter(|_| !is_snapshot(&record)) {
                owner_live = self.opened(&record, live, places, cancel).await?;
            }
            let mut row = entry_json(&record);
            row["sharedSessionIds"] = json!(record.shared_session_ids);
            row["retained"] = json!(is_retained);
            row["ownerLive"] = json!(owner_live);
            row["removable"] = json!(removable);
            let mut held = 0;
            if inspect != Inspect::Nothing && !is_snapshot(&record) && record.state == "ready" {
                held = self.add_checkout_counts(&record, &mut row, inspect, cancel).await?;
            }
            if size {
                self.add_folder_size(&record, &mut row, cancel).await?;
            }
            rows.push((row, held));
        }
        Ok(rows)
    }

    /// `dirty`, `ignored` and `unmerged` of a ready checkout; `null` when git cannot read them. The answer is [`Local::held`], everything
    /// where nothing could be read.
    async fn add_checkout_counts(&self, record: &WorktreeRecord, row: &mut Value, inspect: Inspect, cancel: &CancellationToken) -> Result<u64, ScmFailure> {
        let counts: Result<(usize, usize, usize, u64), ScmFailure> = async {
            let local = self.automatic_keep_paths(record, inspect != Inspect::Chosen, cancel).await?;
            let (tip, unmerged) = self.checkout_unmerged(record, cancel).await?;
            let (dirty, ignored) = (local.dirty.len() + local.ignored.len(), local.ignored.len());
            if inspect != Inspect::Counts {
                let files = self.files_now(record, local.work(), true, cancel).await?;
                row["stamp"] = json!(stamp_of_work(tip.as_deref(), &unmerged, &files));
            }
            if inspect == Inspect::Chosen {
                let files = self.files_now(record, local.work(), false, cancel).await?;
                row["work"] = json!(stamp_of_work(tip.as_deref(), &unmerged, &files));
                // `files` is sorted by path.
                let items = self.include_roots(record);
                let (copies, own): (Vec<&String>, Vec<&String>) = files.keys().partition(|path| covered_by_includes(&items, path));
                row["files"] = json!(own.iter().take(NAMED).collect::<Vec<_>>());
                row["copies"] = json!(copies.iter().take(NAMED).collect::<Vec<_>>());
            }
            Ok((dirty, ignored, unmerged.len(), local.held()))
        }
        .await;
        match counts {
            Ok((dirty, ignored, unmerged, held)) => {
                row["dirty"] = json!(dirty);
                row["ignored"] = json!(ignored);
                row["unmerged"] = json!(unmerged);
                Ok(held)
            }
            Err(error) if error.is_unanswered() => Err(error),
            Err(_) => {
                row["dirty"] = Value::Null;
                row["ignored"] = Value::Null;
                row["unmerged"] = Value::Null;
                Ok(u64::MAX)
            }
        }
    }

    async fn add_folder_size(&self, record: &WorktreeRecord, row: &mut Value, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let path = PathBuf::from(&record.path);
        let probe = path.clone();
        let present = on_lane(self.scm().lane, cancel, move || probe.exists()).await?;
        let measured = if present { Some(self.cached_folder_bytes(&path, cancel).await?) } else { None };
        row["sizeBytes"] = json!(measured.map(|m| m.bytes));
        row["sizeComplete"] = json!(measured.is_none_or(|m| m.complete));
        Ok(())
    }

    /// Keeps a worktree, retired or not, from every automatic removal, or gives it back to them.
    pub async fn set_pinned(&self, entry_id: &str, pinned: bool, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        fn mark(record: &mut WorktreeRecord, pinned: bool) {
            if pinned {
                record.extra.insert("pinned".into(), json!(true));
            } else {
                record.extra.shift_remove("pinned");
            }
        }
        let missing = || errors::missing(Some(entry_id.to_owned()), None, None);
        if let Some(record) = self.record(cancel, entry_id).await? {
            let opened = self.scm().open(&repo_cwd(&record), cancel).await?;
            let _lock = opened.lock_repository().await?;
            let mut current = self.record(cancel, entry_id).await?.filter(|record| !is_snapshot(record)).ok_or_else(missing)?;
            mark(&mut current, pinned);
            return self.put_record(cancel, current).await;
        }
        let entry = self.retired_entry_of(entry_id, cancel).await?.ok_or_else(missing)?;
        let kept = self.with_registry(cancel, move |registry| registry.change_retired(&entry, |entry| mark(&mut entry.record, pinned))).await?;
        if kept { Ok(()) } else { Err(missing()) }
    }

    /// The manual list: every managed worktree with its retention; `removable` also says what the idle limits of the cleanup choose,
    /// by the work an earlier pass found and with `details` also by what the rows count. `details` adds what the worktree list
    /// shows (counts, size, owner title, archive flag, `lastActiveAt`, `cleanupReason` and whether the user keeps it: `pinned`)
    /// and the retired worktrees (`state: retired`, `retiredAt`). Snapshots are included; the caller drops them for the desktop
    /// list.
    pub async fn list_with_retention(
        &self,
        sessions: &Arc<dyn SessionSource>,
        live: &HashSet<String>,
        details: bool,
        now: i64,
        cancel: &CancellationToken,
    ) -> Result<Vec<Value>, ScmFailure> {
        let retained = sessions.stored_session_ids().await?;
        let places = sessions.places().await?;
        let records = self.shown_records(cancel).await?;
        // An unreadable job record stops the cleanup itself (fail closed), so no limit applies then.
        let jobs = sessions.running_jobs().await.ok();
        let mut live = live.clone();
        if details {
            live.extend(jobs.iter().flatten().filter_map(|job| job.owner_session_id.clone()));
        }
        let inspect = if details { Inspect::Counts } else { Inspect::Nothing };
        let (mut rows, held): (Vec<Value>, Vec<u64>) =
            self.rows_of(&records, &live, &retained, Some(&places), inspect, details, cancel).await?.into_iter().unzip();
        let mut policy = self.cleanup_rows(&records, &retained, jobs.as_deref().unwrap_or_default(), &places, cancel).await?;
        for ((policy, row), held) in policy.iter_mut().zip(&rows).zip(held) {
            // A count that could not be read is work to keep.
            let unmerged = row.get("unmerged").map_or(0, |count| count.as_u64().unwrap_or(u64::MAX));
            (policy.dirty, policy.unmerged) = (held, unmerged);
        }
        // A repository inside a checkout is told by this alone: the rows do not look for one.
        for (at, told) in self.work_that_stands(&records, cancel).await? {
            let policy = &mut policy[at];
            (policy.dirty, policy.unmerged) = (policy.dirty.max(told.dirty), policy.unmerged.max(told.unmerged));
            policy.archivable = told.archivable;
        }
        // `None`: the marks could not be read. A row then carries no `ownerArchived` and no `cleanupReason` (both optional in
        // `DesktopManagedWorktreeRow`): unknown is not "not archived" and not "kept".
        let reasons = match &jobs {
            Some(_) => self.listed_choice(sessions, &policy, now).await,
            None => Some(HashMap::new()),
        };
        for (row, policy) in rows.iter_mut().zip(&policy) {
            let chosen = reasons.as_ref().and_then(|reasons| reasons.get(&policy.id));
            if chosen.is_some() {
                row["removable"] = json!(true);
            }
            if details {
                row["pinned"] = json!(policy.pinned);
                row["lastActiveAt"] = json!(Some(row_activity(policy)).filter(|at| *at > 0));
                if reasons.is_some() {
                    row["cleanupReason"] = json!(chosen.map(|reason| if *reason == CleanupReason::Age { "age" } else { "count" }));
                }
            }
        }
        if !details {
            return Ok(rows);
        }
        for entry in self.with_registry(cancel, |registry| registry.retired()).await? {
            let mut row = retired_row(&entry, &live, &retained);
            row["lastActiveAt"] = json!(Some(entry.record.created_at).filter(|at| *at > 0));
            row["cleanupReason"] = Value::Null;
            rows.push(row);
        }
        let titles: HashMap<&str, &str> = places.iter().filter_map(|place| Some((place.id.as_str(), place.title.as_deref()?))).collect();
        let archived = sessions.archived().await;
        for row in &mut rows {
            let owner = text(row, "ownerSessionId");
            row["ownerTitle"] = json!(owner.as_deref().and_then(|id| titles.get(id)).filter(|title| !title.is_empty()));
            if let Some(archived) = &archived {
                row["ownerArchived"] = json!(owner.is_some_and(|id| archived.contains(&id)));
            }
        }
        Ok(rows)
    }
}

/// The rows of the desktop list: read-only snapshots (no branch) stay out of it.
pub fn without_snapshots(rows: Vec<Value>) -> Vec<Value> {
    rows.into_iter().filter(|row| row.get("kind").and_then(Value::as_str) != Some("snapshot")).collect()
}
