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
    async fn hold(&self, folder: &Path, by_user: bool) -> Result<Box<dyn Send>, ScmFailure> {
        self.0.upgrade().ok_or_else(|| folder_in_use(Vec::new()))?.take_unused(folder, None, false, by_user).await
    }
}

/// Who works in this process, each folder at its real place: a session, a command and a terminal name theirs as they were given it.
struct LiveUsers {
    spawns: Vec<String>,
    sessions: Vec<LiveSession>,
    /// The folders of the commands that run in the background.
    jobs: Vec<String>,
    terminals: Vec<TerminalFolder>,
}

impl Inner {
    async fn live_users(&self) -> Result<LiveUsers, ScmFailure> {
        // Spawns first: a worker whose start ends meanwhile is found as a session at work.
        let (mut spawns, mut sessions) = (self.gate.spawn_folders(), self.host.live_sessions());
        let mut jobs = self.job_folders().await;
        let mut terminals = self.host.terminal_folders().await;
        let mut folders: Vec<&mut String> = spawns.iter_mut().chain(sessions.iter_mut().filter_map(|s| s.cwd.as_mut())).chain(&mut jobs).collect();
        folders.extend(terminals.iter_mut().map(|terminal| &mut terminal.cwd));
        let real = self.real(folders.iter().map(|folder| (**folder).clone()).collect()).await?;
        for (folder, real) in folders.into_iter().zip(real) {
            *folder = real;
        }
        Ok(LiveUsers { spawns, sessions, jobs, terminals })
    }

    async fn job_folders(&self) -> Vec<String> {
        self.host.running_jobs().await.into_iter().filter(|job| !job.terminal).map(|job| job.cwd).collect()
    }

    /// Whether a background command runs in one of `folders`.
    pub(super) async fn job_in(&self, folders: &[String]) -> Result<bool, ScmFailure> {
        let (folders, jobs) = (self.real(folders.to_vec()).await?, self.real(self.job_folders().await).await?);
        Ok(jobs.iter().any(|job| folders.iter().any(|folder| is_within(folder, job))))
    }

    /// Keeps new work out of `folder` until the answer drops, or refuses while something works in it: a turn that runs or is still
    /// to come, a worker being started, what a session there left in the background, a command, a terminal. The holds stand
    /// before anything is asked, so what arrives meanwhile waits. `actor` is the session that asks, whose own turn may have moved
    /// out of the folder; one that `leaves` it now was found idle by its caller. `by_user`: the user asked for the removal in the
    /// app, which closes the terminals that stand idle there.
    pub(super) async fn take_unused(self: &Arc<Self>, folder: &Path, actor: Option<&str>, leaves: bool, by_user: bool) -> Result<Box<dyn Send>, ScmFailure> {
        let folder = self.real(vec![text(folder)]).await?.remove(0);
        let inside = |cwd: &str| is_within(&folder, cwd);

        let removing = self.gate.hold_folder_to_remove(actor.unwrap_or(""), &folder)?;
        let checkout = Checkout { top_level: folder.clone(), external: false };
        let holds = (removing, self.gate.hold_activity(&[(folder.clone(), checkout)], actor)?);

        let users = self.live_users().await?;
        let leaving = actor.filter(|_| leaves);
        let here: Vec<LiveSession> = users.sessions.into_iter().filter(|s| Some(s.id.as_str()) != leaving && s.cwd.as_deref().is_some_and(inside)).collect();
        let working: Vec<String> = here.iter().filter(|s| s.active).map(|s| s.id.clone()).collect();
        if !working.is_empty() || users.spawns.iter().any(|cwd| inside(cwd)) {
            return Err(folder_in_use(working));
        }
        let ids: Vec<String> = here.into_iter().map(|s| s.id).collect();
        if users.jobs.iter().any(|cwd| inside(cwd)) || self.host.shell_job_count(&ids).await > 0 {
            return Err(errors::busy(RefusalReason::FolderShellJobs));
        }
        let unfinished = self.host.unfinished(ids).await;
        if !unfinished.is_empty() || users.terminals.iter().any(|terminal| (terminal.busy || !by_user) && inside(&terminal.cwd)) {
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
        let users = self.live_users().await?;
        let folders = self.real(rows.iter().map(|row| row["path"].as_str().unwrap_or_default().to_owned()).collect()).await?;
        let records = self.ops.records(cancel).await?;
        for (row, path) in rows.iter_mut().zip(folders) {
            let record = records.iter().find(|record| same_path(&record.path, &path));
            let here: Vec<&LiveSession> = users.sessions.iter().filter(|s| s.cwd.as_deref().is_some_and(|cwd| is_within(&path, cwd))).collect();
            let idle: Vec<String> = here.iter().map(|s| s.id.clone()).collect();
            let in_use = here.iter().any(|s| s.active || !s.closed && !is_agent(s))
                || users.spawns.iter().chain(&users.jobs).any(|cwd| is_within(&path, cwd))
                || users.terminals.iter().any(|terminal| is_within(&path, &terminal.cwd))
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
