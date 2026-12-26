//! The managed-worktree list (Node `manager.mjs` `listManagedWorktrees` and `maintenance.mjs`
//! `listWorktreesWithRetention`): every registry record with who keeps it, and for the
//! Settings → Worktrees list its dirty/unmerged counts, folder size, owner title, archive flag,
//! last activity and the reason the automatic cleanup would take it.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::error::ScmFailure;
use crate::repo::on_lane;
use crate::worktree::errors;
use crate::worktree::housekeeping::repo_cwd;
use crate::worktree::include::covered_by_includes;
use crate::worktree::maintenance::CleanupReason;
use crate::worktree::maintenance::CleanupRow;
use crate::worktree::maintenance::SelectOptions;
use crate::worktree::maintenance::SessionSource;
use crate::worktree::maintenance::ShellJob;
use crate::worktree::maintenance::row_activity;
use crate::worktree::maintenance::select_worktree_cleanup;
use crate::worktree::maintenance::within;
use crate::worktree::manager::Worktrees;
use crate::worktree::manager::entry_json;
use crate::worktree::manager::is_pinned;
use crate::worktree::manager::is_snapshot;
use crate::worktree::measure::stamp_of_work;
use crate::worktree::registry::Retired;
use crate::worktree::registry::WorktreeRecord;

/// The `state` of a listed worktree whose checkout the cleanup took and that is made again when its conversation goes on.
pub const RETIRED: &str = "retired";

/// A retired worktree as a row of the list: no folder, so nothing to count or measure.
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
        ("dirty", json!(0)),
        ("ignored", json!(0)),
        ("unmerged", json!(0)),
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

fn owners_of(row: &Value) -> Vec<String> {
    let shared = row.get("sharedSessionIds").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
    text(row, "ownerSessionId").into_iter().chain(shared.map(str::to_owned)).filter(|id| !id.is_empty()).collect()
}

/// The policy's view of a listed row; a count that could not be read is work to keep.
fn cleanup_row(row: &Value) -> CleanupRow {
    let count = |key: &str| match row.get(key) {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(u64::MAX),
        Some(Value::Null) => u64::MAX,
        _ => 0,
    };
    CleanupRow {
        id: text(row, "id").unwrap_or_default(),
        repo_common_dir: text(row, "repoCommonDir").unwrap_or_default(),
        is_snapshot: row.get("kind").and_then(Value::as_str) == Some("snapshot"),
        state: text(row, "state").unwrap_or_default(),
        dirty: count("dirty"),
        unmerged: count("unmerged"),
        in_use: false,
        owner_session_id: text(row, "ownerSessionId"),
        shared_session_ids: row.get("sharedSessionIds").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect(),
        created_at: row.get("createdAt").and_then(Value::as_i64).unwrap_or(0),
        pinned: row.get("pinned") == Some(&Value::Bool(true)),
        ..CleanupRow::default()
    }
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

/// What the count/age limits are chosen over: the listed rows, who is live and what runs.
struct Listed<'a> {
    rows: &'a [Value],
    jobs: &'a [ShellJob],
    activity: &'a HashMap<String, i64>,
    now: i64,
}

impl Worktrees {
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
        self.rows_of(self.all_records(cancel).await?, live, retained, inspect, size, cancel).await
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
            None => self.all_records(cancel).await?,
        };
        let mut rows = self.rows_of(records.clone(), live, &retained, if chosen { Inspect::Chosen } else { Inspect::Listed }, false, cancel).await?;
        for (record, row) in records.iter().zip(&mut rows) {
            let decided = record.state == "deleting" && !Self::is_automatic(record) && !self.worked_in_since(record, cancel).await.unwrap_or(true);
            let mut sessions = record.owner_session_id.iter().chain(&record.shared_session_ids);
            row["pinned"] = json!(is_pinned(record));
            row["favorite"] = json!(favorites.as_ref().is_none_or(|favorites| sessions.any(|id| favorites.contains(id))));
            row["decided"] = json!(decided);
        }
        Ok(rows)
    }

    async fn rows_of(
        &self,
        records: Vec<WorktreeRecord>,
        live: &HashSet<String>,
        retained: &HashSet<String>,
        inspect: Inspect,
        size: bool,
        cancel: &CancellationToken,
    ) -> Result<Vec<Value>, ScmFailure> {
        let mut rows = Vec::new();
        for stored in records {
            let mut record = stored;
            record.branch = self.checked_out_branch_of(&record, cancel).await?;
            let (owner_live, is_retained, removable) = self.retention_of(&record, live, retained, cancel).await?;
            let mut row = entry_json(&record);
            row["sharedSessionIds"] = json!(record.shared_session_ids);
            row["retained"] = json!(is_retained);
            row["ownerLive"] = json!(owner_live);
            row["removable"] = json!(removable);
            if inspect != Inspect::Nothing && !is_snapshot(&record) && record.state == "ready" {
                self.add_checkout_counts(&record, &mut row, inspect, cancel).await?;
            }
            if size {
                self.add_folder_size(&record, &mut row, cancel).await?;
            }
            rows.push(row);
        }
        Ok(rows)
    }

    /// `dirty`, `ignored` and `unmerged` of a ready checkout; `null` when git cannot read them.
    async fn add_checkout_counts(&self, record: &WorktreeRecord, row: &mut Value, inspect: Inspect, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let counts: Result<(usize, usize, usize), ScmFailure> = async {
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
            Ok((dirty, ignored, unmerged.len()))
        }
        .await;
        match counts {
            Ok((dirty, ignored, unmerged)) => {
                row["dirty"] = json!(dirty);
                row["ignored"] = json!(ignored);
                row["unmerged"] = json!(unmerged);
            }
            Err(ScmFailure::Cancelled) => return Err(ScmFailure::Cancelled),
            Err(_) => {
                row["dirty"] = Value::Null;
                row["ignored"] = Value::Null;
                row["unmerged"] = Value::Null;
            }
        }
        Ok(())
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

    /// The count/age limits' choice over already listed rows (uncapped), as the list shows it. `None`: the favorites the
    /// choice depends on could not be read, so no row's reason is decided.
    async fn listed_cleanup_reasons(&self, sessions: &Arc<dyn SessionSource>, listed: &Listed<'_>) -> Option<HashMap<String, CleanupReason>> {
        let settings = self.current_settings().await;
        if !settings.auto_cleanup {
            return Some(HashMap::new());
        }
        let favorites = sessions.favorites().await?;
        if settings.max_worktrees == 0 && settings.unused_days == 0 {
            return Some(HashMap::new());
        }
        let mut policy_rows: Vec<CleanupRow> = listed.rows.iter().map(cleanup_row).collect();
        for (policy, row) in policy_rows.iter_mut().zip(listed.rows) {
            let path = text(row, "path").unwrap_or_default();
            if listed.jobs.iter().any(|job| job.cwd.as_deref().is_some_and(|cwd| within(&path, cwd))) {
                policy.in_use = true;
            }
        }
        let options = SelectOptions {
            now: listed.now,
            activity: listed.activity,
            favorite_session_ids: &favorites,
            potential: false,
            repo_common_dir: None,
            max_removals: usize::MAX,
            idle_ms: None,
        };
        Some(select_worktree_cleanup(&policy_rows, &settings, &options).into_iter().map(|picked| (picked.id, picked.reason)).collect())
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
        let (id, session) = (entry.record.id, entry.record.owner_session_id);
        let kept =
            self.with_registry(cancel, move |registry| registry.change_retired(&id, session.as_deref(), |entry| mark(&mut entry.record, pinned))).await?;
        kept.map(|_| ()).ok_or_else(missing)
    }

    /// The manual list: every managed worktree with its retention. `details` adds what the
    /// worktree list shows (counts, size, owner title, archive flag, `lastActiveAt`,
    /// `cleanupReason` and whether the user keeps it: `pinned`) and the retired worktrees
    /// (`state: retired`, `retiredAt`). Snapshots are included; the caller drops them for the desktop list.
    pub async fn list_with_retention(
        &self,
        sessions: &Arc<dyn SessionSource>,
        live: &HashSet<String>,
        details: bool,
        now: i64,
        cancel: &CancellationToken,
    ) -> Result<Vec<Value>, ScmFailure> {
        let retained = sessions.stored_session_ids().await?;
        if !details {
            return self.list_managed(live, &retained, false, false, cancel).await;
        }
        // An unreadable job record stops the cleanup itself (fail closed), so no limit applies then.
        let jobs = sessions.running_jobs().await.ok();
        let mut live = live.clone();
        live.extend(jobs.iter().flatten().filter_map(|job| job.owner_session_id.clone()));
        let mut rows = self.list_managed(&live, &retained, true, true, cancel).await?;
        let pinned: HashSet<String> = self.all_records(cancel).await?.into_iter().filter(is_pinned).map(|record| record.id).collect();
        for row in &mut rows {
            row["pinned"] = json!(text(row, "id").is_some_and(|id| pinned.contains(&id)));
        }
        rows.extend(self.with_registry(cancel, |registry| registry.retired()).await?.iter().map(|entry| retired_row(entry, &live, &retained)));
        let owners: Vec<String> = rows.iter().flat_map(owners_of).collect();
        let activity = sessions.activity(&owners).await;
        // `None`: the marks could not be read. A row then carries no `ownerArchived` and no `cleanupReason` (both optional in
        // `DesktopManagedWorktreeRow`): unknown is not "not archived" and not "kept".
        let archived = sessions.archived().await;
        let last_active: HashMap<String, i64> = activity.iter().filter_map(|(id, a)| a.last_active_at.map(|at| (id.clone(), at))).collect();
        let reasons = match &jobs {
            Some(jobs) => self.listed_cleanup_reasons(sessions, &Listed { rows: &rows, jobs, activity: &last_active, now }).await,
            None => Some(HashMap::new()),
        };
        Ok(rows
            .into_iter()
            .map(|mut row| {
                let owner = text(&row, "ownerSessionId");
                let title = owner.as_ref().and_then(|id| activity.get(id)).and_then(|a| a.title.clone()).filter(|title| !title.is_empty());
                let last = row_activity(&cleanup_row(&row), &last_active);
                row["ownerTitle"] = json!(title);
                if let Some(archived) = &archived {
                    row["ownerArchived"] = json!(owner.as_ref().is_some_and(|id| archived.contains(id)));
                }
                row["lastActiveAt"] = if last == 0 { Value::Null } else { json!(last) };
                if let Some(reasons) = &reasons {
                    row["cleanupReason"] = match text(&row, "id").and_then(|id| reasons.get(&id).copied()) {
                        Some(CleanupReason::Age) => json!("age"),
                        Some(CleanupReason::Count) => json!("count"),
                        None => Value::Null,
                    };
                }
                row
            })
            .collect())
    }
}

/// The rows of the desktop list: read-only snapshots (no branch) stay out of it.
pub fn without_snapshots(rows: Vec<Value>) -> Vec<Value> {
    rows.into_iter().filter(|row| row.get("kind").and_then(Value::as_str) != Some("snapshot")).collect()
}
