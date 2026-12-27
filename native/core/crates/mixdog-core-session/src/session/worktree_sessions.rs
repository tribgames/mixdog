//! [`SessionSource`] over the stored sessions: what the worktree maintenance reads of the session
//! layer.
//!
//! - The ids are the store folder's listing, the session folders not carrying the delete mark
//!   (a closed session's record stays listed). A folder that cannot be listed is Node's own
//!   readdir text, never "no sessions".
//! - Favorites and archives are the desktop's marks, which are the session's own header here
//!   (`favoriteAt`, `archivedAt`, positive when set: [`sidebar_flag`]); the core always hosts
//!   them, so they are never "unknown". A session whose record cannot be read carries none.
//! - Where each session works and when it last did (`subAgentActivityAt`) is one read of the index's rows; an index that cannot be
//!   read is an error.
//! - The running jobs are the background shells this process's task registry holds; a running
//!   shell without a folder refuses the listing. A record another live process keeps running, or
//!   one a gone runtime left running, is not counted: a gone runtime's record ends as failed at
//!   the next start (`ExecRuntime::reconcile_lost_jobs`, a pass beside the start, not before it).

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_scm::error::ScmFailure;
use mixdog_scm::worktree::maintenance::SessionPlace;
use mixdog_scm::worktree::maintenance::SessionSource;
use mixdog_scm::worktree::maintenance::ShellJob;
use mixdog_spawn::tasks::TaskRegistry;
use mixdog_spawn::tasks::TaskRow;
use mixdog_store::schema::record::Header;
use serde_json::Value;

use super::worktree_consumers::listing_failure;
use super::worktree_state::plain;
use crate::project::aged::Aged;
use crate::session::delete::sidebar_flag;
use crate::session::search_backfill::StoredSearchSessions;
use crate::session::sub_agent_retention::activity_at;

/// The worktree maintenance's view of the stored sessions and the running shells.
pub struct StoredWorktreeSessions {
    stored: Arc<StoredSearchSessions>,
    tasks: Arc<TaskRegistry>,
    /// The archive authority the archived sessions resolve through (an entry overrides a header's stamp).
    archive: Arc<mixdog_store::archive_state::ArchiveStates>,
    /// The marked sessions per header key. Finding them reads every stored session's header on the interactive io lane (a
    /// thousand jobs for a long-lived profile), and Node read one small sidebar file instead: a scan stands until a mark is
    /// written (the store's retention version moves), and overlapping asks share one.
    marks: Aged<&'static str, HashSet<String>>,
    /// How many scans of the stored headers ran.
    scans: AtomicUsize,
}

impl StoredWorktreeSessions {
    /// Over the store view the search backfill and [`StoredConsumers`](super::StoredConsumers)
    /// already share (one listing, one header read) and the shell runtime's task registry
    /// (`ShellControl::tasks()`).
    pub fn new(stored: Arc<StoredSearchSessions>, tasks: Arc<TaskRegistry>, archive: Arc<mixdog_store::archive_state::ArchiveStates>) -> Self {
        Self { stored, tasks, archive, marks: Aged::new(Duration::MAX), scans: AtomicUsize::new(0) }
    }

    async fn marked(&self, key: &'static str) -> Result<HashSet<String>, ScmFailure> {
        // The archive marks also move with the authority's commits: its version is part of the scan's.
        let version = self.stored.retention().wrapping_add(if key == "archivedAt" { self.archive.snapshot().version() } else { 0 });
        self.marks
            .get_at(key, version, || async {
                self.scans.fetch_add(1, Ordering::Relaxed);
                let rows = self.stored.catalog_rows().await.map_err(plain)?;
                // The index resolves each row's archived flag through the archive authority.
                Ok(rows
                    .into_iter()
                    .filter(|listed| if key == "archivedAt" { listed.archived } else { sidebar_flag(&listed.row, key) })
                    .filter_map(|listed| listed.row.get("id").and_then(Value::as_str).map(str::to_owned))
                    .collect())
            })
            .await
    }
}

#[async_trait]
impl SessionSource for StoredWorktreeSessions {
    async fn stored_session_ids(&self) -> Result<HashSet<String>, ScmFailure> {
        let listed = self.stored.listed().await.map_err(|error| listing_failure(error, self.stored.sessions_dir()))?;
        Ok(listed.into_iter().collect())
    }

    fn retention(&self) -> u64 {
        self.stored.retention()
    }

    async fn favorites(&self) -> Option<HashSet<String>> {
        self.marked("favoriteAt").await.ok()
    }

    async fn archived(&self) -> Option<HashSet<String>> {
        self.marked("archivedAt").await.ok()
    }

    async fn places(&self) -> Result<Vec<SessionPlace>, ScmFailure> {
        let rows = self.stored.catalog_rows().await.map_err(plain)?;
        let text = |value: Option<&Value>| value.and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_owned);
        let place = |row: &Header| {
            Some(SessionPlace {
                id: text(row.get("id"))?,
                cwd: text(row.get("cwd")),
                worktree_id: text(row.get("workspace").and_then(|workspace| workspace.get("worktreeId"))),
                last_active_at: activity_at(row) as i64,
                title: text(row.get("title")),
            })
        };
        Ok(rows.iter().filter_map(|listed| place(&listed.row)).collect())
    }

    async fn running_jobs(&self) -> Result<Vec<ShellJob>, ScmFailure> {
        // Every one, not the desktop strip's newest 60 (`host_state`): Node's records are all of them.
        self.tasks
            .list()
            .into_iter()
            .filter(TaskRow::reserves_folder)
            .map(|job| {
                if job.cwd.is_empty() {
                    return Err(plain(format!("Cannot inspect shell job {}.", job.task_id)));
                }
                Ok(ShellJob { cwd: Some(job.cwd), owner_session_id: job.owner })
            })
            .collect()
    }
}
