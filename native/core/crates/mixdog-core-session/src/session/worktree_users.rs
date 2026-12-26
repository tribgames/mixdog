//! Who works in a checkout, asked by the automatic cleanup right before it takes one
//! ([`FolderUsers`]): the turns, workers, background commands and terminals of this process. A
//! conversation that is only open there is no user of it.

use std::path::Path;
use std::sync::Weak;

use mixdog_scm::worktree::idle::FolderUsers;

use super::*;

pub(super) struct CheckoutUsers(pub Weak<Inner>);

#[async_trait]
impl FolderUsers for CheckoutUsers {
    /// The holds stand before anything is asked, so what arrives meanwhile waits for the cleanup to end.
    async fn hold(&self, folder: &Path) -> Result<Box<dyn Send>, ScmFailure> {
        let inner = self.0.upgrade().ok_or_else(|| folder_in_use(Vec::new()))?;
        // A session may name the folder through a link, or the store lie behind one.
        let real = inner.ops.wt.canonical_paths(vec![folder.to_path_buf()], &CancellationToken::new()).await?;
        let named = text(folder);
        let names: Vec<String> = real.iter().map(|path| text(path)).filter(|path| !same_path(path, &named)).chain([named.clone()]).collect();
        let inside = |cwd: &str| names.iter().any(|name| is_within(name, cwd));

        let mut holds: Vec<Box<dyn Send>> = Vec::new();
        for name in &names {
            holds.push(Box::new(inner.gate.hold_checkout_folder("", name, true)?));
        }
        let checkouts: Vec<(String, Checkout)> = names.iter().map(|name| (name.clone(), Checkout { top_level: name.clone(), external: false })).collect();
        holds.push(Box::new(inner.gate.hold_activity(&checkouts, None)?));

        let here: Vec<LiveSession> = inner.host.live_sessions().into_iter().filter(|s| s.cwd.as_deref().is_some_and(inside)).collect();
        let working: Vec<String> = here.iter().filter(|s| s.active).map(|s| s.id.clone()).collect();
        if !working.is_empty() || names.iter().any(|name| inner.gate.spawning_in(name)) {
            return Err(folder_in_use(working));
        }
        let ids: Vec<String> = here.into_iter().map(|s| s.id).collect();
        if inner.host.running_jobs().await.iter().any(|job| !job.terminal && inside(&job.cwd)) || inner.host.shell_job_count(&ids).await > 0 {
            return Err(errors::busy(RefusalReason::FolderShellJobs));
        }
        if inner.host.terminal_folders().await.iter().any(|cwd| inside(cwd)) {
            return Err(folder_in_use(Vec::new()));
        }
        Ok(Box::new(holds))
    }
}
