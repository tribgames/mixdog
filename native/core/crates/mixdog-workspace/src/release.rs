//! The release hook for "a folder is going away" (a project deleted, a managed worktree removed): whatever holds the folder
//! open registers a [`FolderRelease`]; `project/delete` and worktree removal both run all of them.

use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;

#[async_trait]
pub trait FolderRelease: Send + Sync {
    fn name(&self) -> &str;
    /// Lets go of everything held at or under `root`. A failure is reported, never swallowed.
    async fn release_under(&self, root: &Path) -> Result<(), String>;
    /// `root` is a project again: what was let go of there and is still wanted is taken back.
    async fn restore_under(&self, _root: &Path) {}
}

/// A hook that did not release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseFailure {
    pub name: String,
    pub error: String,
}

#[derive(Default)]
pub struct FolderReleases {
    hooks: Mutex<Vec<Arc<dyn FolderRelease>>>,
}

impl FolderReleases {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn add(&self, hook: Arc<dyn FolderRelease>) {
        self.hooks.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(hook);
    }

    /// Runs every hook for `root`, one after the other; the failures of those that failed.
    pub async fn release_under(&self, root: &Path) -> Vec<ReleaseFailure> {
        let hooks: Vec<_> = self.hooks.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let mut failures = Vec::new();
        for hook in hooks {
            if let Err(error) = hook.release_under(root).await {
                failures.push(ReleaseFailure { name: hook.name().to_owned(), error });
            }
        }
        failures
    }

    /// Tells every hook that `root` is a project again.
    pub async fn restore_under(&self, root: &Path) {
        let hooks: Vec<_> = self.hooks.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        for hook in hooks {
            hook.restore_under(root).await;
        }
    }
}
