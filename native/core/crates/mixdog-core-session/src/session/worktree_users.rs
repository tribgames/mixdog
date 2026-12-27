//! Who works in a checkout, asked before any removal takes one, the cleanup's ([`FolderUsers`]) and a requested one alike: the
//! turns, workers, background commands and terminals of this process. A conversation or a finished agent that only has its place
//! there is no user of it, nor is, to the user's own removal, a terminal no command is known to run in.

use std::path::Path;
use std::sync::Weak;

use mixdog_scm::worktree::idle::FolderUsers;

use super::*;

pub(super) struct CheckoutUsers(pub Weak<Inner>);

#[async_trait]
impl FolderUsers for CheckoutUsers {
    async fn hold(&self, folder: &Path) -> Result<Box<dyn Send>, ScmFailure> {
        self.0.upgrade().ok_or_else(|| folder_in_use(Vec::new()))?.take_unused(folder, None, false, false).await
    }
}

impl Inner {
    /// Keeps new work out of `folder` until the answer drops, or refuses while something works in it: a turn that runs or is still
    /// to come, a worker being started, what a session there left in the background, a command, a terminal. The holds stand
    /// before anything is asked, so what arrives meanwhile waits. `actor` is the session that asks, whose own turn may have moved
    /// out of the folder; one that `leaves` it now was found idle by its caller. `by_user`: the user asked for the removal in the
    /// app, which closes the terminals that stand idle there.
    pub(super) async fn take_unused(self: &Arc<Self>, folder: &Path, actor: Option<&str>, leaves: bool, by_user: bool) -> Result<Box<dyn Send>, ScmFailure> {
        // Asked once, so that every comparison below knows the folder by any of its spellings.
        self.ops.wt.canonical_paths(vec![folder.to_path_buf()], &CancellationToken::new()).await?;
        let folder = text(folder);
        let inside = |cwd: &str| is_within(&folder, cwd);

        let removing = self.gate.hold_folder_to_remove(actor.unwrap_or(""), &folder)?;
        let checkout = Checkout { top_level: folder.clone(), external: false };
        let holds = (removing, self.gate.hold_activity(&[(folder.clone(), checkout)], actor)?);

        let leaving = actor.filter(|_| leaves);
        let here: Vec<LiveSession> =
            self.host.live_sessions().into_iter().filter(|s| Some(s.id.as_str()) != leaving && s.cwd.as_deref().is_some_and(inside)).collect();
        let working: Vec<String> = here.iter().filter(|s| s.active).map(|s| s.id.clone()).collect();
        if !working.is_empty() || self.gate.spawning_in(&folder) {
            return Err(folder_in_use(working));
        }
        let ids: Vec<String> = here.into_iter().map(|s| s.id).collect();
        if self.host.running_jobs().await.iter().any(|job| !job.terminal && inside(&job.cwd)) || self.host.shell_job_count(&ids).await > 0 {
            return Err(errors::busy(RefusalReason::FolderShellJobs));
        }
        let unfinished = self.host.unfinished(ids).await;
        let terminal_blocks = |terminal: &TerminalFolder| (terminal.busy || !by_user) && inside(&terminal.cwd);
        if !unfinished.is_empty() || self.host.terminal_folders().await.iter().any(terminal_blocks) {
            return Err(folder_in_use(unfinished));
        }
        Ok(Box::new(holds))
    }

    /// Says `inUse` of each row of a branch menu's `occupancy` that a session's worktree holds: something works in the folder, as
    /// [`Self::take_unused`] finds it, or an open conversation lives there. One that only opened it for others does not.
    pub(super) async fn mark_in_use(&self, occupancy: &mut JsonValue, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let mut rows: Vec<&mut JsonValue> = occupancy.as_array_mut().into_iter().flatten().filter(|row| row["kind"] == "session").collect();
        if rows.is_empty() {
            return Ok(());
        }
        let is_agent = |s: &LiveSession| s.owner.as_deref().is_some_and(mixdog_store::agent_mode::is_agent_owner_text);
        let (live, jobs, terminals) = (self.host.live_sessions(), self.host.running_jobs().await, self.host.terminal_folders().await);
        let records = self.ops.records(cancel).await?;
        for row in &mut rows {
            let path = row["path"].as_str().unwrap_or_default().to_owned();
            let record = records.iter().find(|record| same_path(&record.path, &path));
            let here: Vec<&LiveSession> = live.iter().filter(|s| s.cwd.as_deref().is_some_and(|cwd| is_within(&path, cwd))).collect();
            let idle: Vec<String> = here.iter().map(|s| s.id.clone()).collect();
            let in_use = here.iter().any(|s| s.active || !s.closed && !is_agent(s))
                || self.gate.spawning_in(&path)
                || jobs.iter().any(|job| !job.terminal && is_within(&path, &job.cwd))
                || terminals.iter().any(|terminal| is_within(&path, &terminal.cwd))
                || !idle.is_empty() && (self.host.shell_job_count(&idle).await > 0 || !self.host.unfinished(idle).await.is_empty())
                || match record {
                    Some(record) => self.ops.wt.leased_elsewhere(record, cancel).await?,
                    None => false,
                };
            row["inUse"] = json!(in_use);
        }
        Ok(())
    }
}
