//! Who works in a checkout, asked before any removal takes one, the cleanup's ([`FolderUsers`]) and a requested one alike: the
//! turns, workers, background commands and terminals of this process. A conversation or a finished agent that only has its place
//! there is no user of it.

use std::path::Path;
use std::sync::Weak;

use mixdog_scm::worktree::idle::FolderUsers;

use super::*;

pub(super) struct CheckoutUsers(pub Weak<Inner>);

#[async_trait]
impl FolderUsers for CheckoutUsers {
    async fn hold(&self, folder: &Path) -> Result<Box<dyn Send>, ScmFailure> {
        self.0.upgrade().ok_or_else(|| folder_in_use(Vec::new()))?.take_unused(folder, None, false).await
    }
}

impl Inner {
    /// Keeps new work out of `folder` until the answer drops, or refuses while something works in it: a turn that runs or is still
    /// to come, a worker being started, what a session there left in the background, a command, a terminal. The holds stand
    /// before anything is asked, so what arrives meanwhile waits. `actor` is the session that asks, whose own turn may have moved
    /// out of the folder; one that `leaves` it now was found idle by its caller.
    pub(super) async fn take_unused(self: &Arc<Self>, folder: &Path, actor: Option<&str>, leaves: bool) -> Result<Box<dyn Send>, ScmFailure> {
        // A session may name the folder through a link, or the store lie behind one.
        let real = self.ops.wt.canonical_paths(vec![folder.to_path_buf()], &CancellationToken::new()).await?;
        let named = text(folder);
        let names: Vec<String> = real.iter().map(|path| text(path)).filter(|path| !same_path(path, &named)).chain([named.clone()]).collect();
        let inside = |cwd: &str| names.iter().any(|name| is_within(name, cwd));

        let mut holds: Vec<Box<dyn Send>> = Vec::new();
        for name in &names {
            holds.push(Box::new(self.gate.hold_checkout_folder(actor.unwrap_or(""), name, true)?));
        }
        let checkouts: Vec<(String, Checkout)> = names.iter().map(|name| (name.clone(), Checkout { top_level: name.clone(), external: false })).collect();
        holds.push(Box::new(self.gate.hold_activity(&checkouts, actor)?));

        let leaving = actor.filter(|_| leaves);
        let here: Vec<LiveSession> =
            self.host.live_sessions().into_iter().filter(|s| Some(s.id.as_str()) != leaving && s.cwd.as_deref().is_some_and(inside)).collect();
        let working: Vec<String> = here.iter().filter(|s| s.active).map(|s| s.id.clone()).collect();
        if !working.is_empty() || names.iter().any(|name| self.gate.spawning_in(name)) {
            return Err(folder_in_use(working));
        }
        let ids: Vec<String> = here.into_iter().map(|s| s.id).collect();
        if self.host.running_jobs().await.iter().any(|job| !job.terminal && inside(&job.cwd)) || self.host.shell_job_count(&ids).await > 0 {
            return Err(errors::busy(RefusalReason::FolderShellJobs));
        }
        let unfinished = self.host.unfinished(ids).await;
        if !unfinished.is_empty() || self.host.terminal_folders().await.iter().any(|cwd| inside(cwd)) {
            return Err(folder_in_use(unfinished));
        }
        Ok(Box::new(holds))
    }
}
