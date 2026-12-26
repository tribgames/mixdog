//! Host seam for isolated worker checkouts and Lead-only single-patch integration.
//!
//! `mixdog-agent` stays free of `mixdog-scm` dependencies; the session/daemon layer implements
//! [`IsolationPort`] over `mixdog_scm::worktree::isolated::IsolatedWorkers`.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_tools::orch::agent::IntegrateView;
use tokio_util::sync::CancellationToken;

#[derive(Default, Debug)]
struct CopyOccupancy {
    integrating: bool,
    active_uses: usize,
}

/// Coordinates exclusive integration reservations with concurrent admissions targeting an isolated
/// worker copy so admission and reservation happen atomically under one lock.
#[derive(Clone, Default, Debug)]
pub struct CopyGate {
    inner: Arc<Mutex<HashMap<String, CopyOccupancy>>>,
}

#[derive(Debug)]
pub struct CopyReservation {
    inner: Arc<Mutex<HashMap<String, CopyOccupancy>>>,
    worker_id: String,
}

impl Drop for CopyReservation {
    fn drop(&mut self) {
        let mut map = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = map.get_mut(&self.worker_id) {
            entry.integrating = false;
            if entry.active_uses == 0 {
                map.remove(&self.worker_id);
            }
        }
    }
}

/// RAII admission guard held while a spawn, respawn, resume, or send targeting an isolated copy is
/// being prepared, registered, or executed, preventing `integrate` from racing in between.
#[derive(Debug)]
pub struct CopyUseGuard {
    inner: Arc<Mutex<HashMap<String, CopyOccupancy>>>,
    worker_id: String,
}

impl Drop for CopyUseGuard {
    fn drop(&mut self) {
        let mut map = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = map.get_mut(&self.worker_id) {
            entry.active_uses = entry.active_uses.saturating_sub(1);
            if !entry.integrating && entry.active_uses == 0 {
                map.remove(&self.worker_id);
            }
        }
    }
}

impl CopyGate {
    /// Atomically reserves `worker_id` for integration, refusing if another integrate or any
    /// admitted spawn/send/resume use currently holds the copy.
    pub fn reserve_integrate(&self, worker_id: &str, target_label: &str) -> Result<CopyReservation, String> {
        let mut map = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = map.entry(worker_id.to_owned()).or_default();
        if entry.integrating {
            return Err(format!("agent integrate: isolated worker copy for \"{target_label}\" is already being integrated"));
        }
        if entry.active_uses > 0 {
            return Err(format!(
                "agent integrate: worker \"{target_label}\" is starting or running a turn in this copy; wait for it to finish or cancel it before integrating"
            ));
        }
        entry.integrating = true;
        Ok(CopyReservation { inner: Arc::clone(&self.inner), worker_id: worker_id.to_owned() })
    }

    /// Atomically admits one use of `worker_id`, refusing if an integrate currently holds it.
    pub fn admit_use(&self, worker_id: &str) -> Result<CopyUseGuard, String> {
        let mut map = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = map.entry(worker_id.to_owned()).or_default();
        if entry.integrating {
            return Err(format!("agent: isolated worker copy \"{worker_id}\" is currently being integrated"));
        }
        entry.active_uses += 1;
        Ok(CopyUseGuard { inner: Arc::clone(&self.inner), worker_id: worker_id.to_owned() })
    }
}

/// Metadata of a prepared isolated worker checkout, persisted on the worker session header.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct IsolatedWorkerInfo {
    pub worker_id: String,
    pub worktree_root: String,
    pub effective_cwd: String,
    /// The Lead's folder the copy was made from.
    pub source_cwd: String,
    pub build_dir: String,
    /// Session id currently bound to this isolated checkout, if any.
    pub worker_session_id: Option<String>,
    /// True when this checkout was freshly created for the current spawn (so a failed or
    /// cancelled spawn removes it immediately instead of leaving an orphan).
    pub cleanup_on_failure: bool,
    /// One line per dependency setup that failed when the copy was made.
    pub setup_failures: Vec<String>,
}

impl IsolatedWorkerInfo {
    /// What the one who spawns an agent into this copy reads of the failed setups; empty without one.
    pub fn setup_note(&self) -> String {
        if self.setup_failures.is_empty() {
            return String::new();
        }
        format!("the isolated copy was made without: {} (the agent is told)", self.setup_failures.join("; "))
    }

    /// What the agent in this copy reads after its brief; empty when every setup completed. Skills are chosen from the
    /// text it is appended to: `\$` is no mention, and without a backtick it moves no code span of the brief.
    pub fn setup_reminder(&self) -> String {
        if self.setup_failures.is_empty() {
            return String::new();
        }
        let lines: Vec<String> = self.setup_failures.iter().map(|line| format!("- {}", line.replace('<', "‹").replace('$', "\\$").replace('`', "'"))).collect();
        format!(
            "\n\n<system-reminder>\nNot prepared when this isolated copy was made; repair it only if your work needs it:\n{}\n</system-reminder>",
            lines.join("\n")
        )
    }
}

/// Structured failure surfaced verbatim (including its typed `[reason]` code) to Lead.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct IsolationFailure {
    pub code: String,
    pub message: String,
    pub paths: Vec<String>,
}

impl IsolationFailure {
    pub fn display(&self) -> String {
        if self.paths.is_empty() {
            format!("[{}] {}", self.code, self.message)
        } else {
            format!("[{}] {} (paths: {})", self.code, self.message, self.paths.join(", "))
        }
    }
}

#[async_trait]
pub trait IsolationPort: Send + Sync {
    /// Creates an isolated detached checkout snapshotted from Lead's active checkout.
    /// Fails with a typed reason before any worker starts when unsupported/unsafe/non-git/too large.
    async fn create_worker(
        &self,
        lead_cwd: &str,
        owner_session_id: &str,
        worker_tag_hint: &str,
        cancel: &CancellationToken,
    ) -> Result<IsolatedWorkerInfo, IsolationFailure>;

    /// Lead-only integration: checks one patch (`copy baseline -> copy's current effective tree`)
    /// against Lead's working tree and, only if it applies cleanly as a whole, applies it unstaged
    /// and uncommitted, then removes the copy.
    async fn integrate(
        &self,
        worker_id: &str,
        lead_cwd: &str,
        owner_session_id: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<IntegrateView, IsolationFailure>;

    /// Checks whether a persisted worker session belongs to an isolated checkout.
    /// `asking` is the session that owns the agent in `cwd`: a copy bound to `asking` itself is its own, which a
    /// sub-agent of an isolated worker only works in, and is not that agent's.
    async fn worker_for_cwd(&self, cwd: &str, asking: &str, cancel: &CancellationToken) -> Option<IsolatedWorkerInfo>;

    /// Looks up the isolated checkout bound to `session_id`, if any.
    async fn worker_for_session(&self, _session_id: &str, _cancel: &CancellationToken) -> Option<IsolatedWorkerInfo> {
        None
    }

    /// Looks up the latest isolated checkout owned by `owner_session_id` with `tag` for `lead_cwd`'s
    /// repository, if any.
    async fn worker_for_tag(&self, _owner_session_id: &str, _tag: &str, _lead_cwd: &str, _cancel: &CancellationToken) -> Option<IsolatedWorkerInfo> {
        None
    }

    /// Associates a created worker session id with its isolated checkout.
    async fn bind_worker_session(&self, _worker_id: &str, _session_id: &str, _cancel: &CancellationToken) -> Result<(), IsolationFailure> {
        Ok(())
    }

    /// Removes an isolated worker checkout, its git worktree lock, its base ref, and build dir.
    async fn remove_worker(&self, _worker_id: &str, _cancel: &CancellationToken) -> Result<(), IsolationFailure> {
        Ok(())
    }

    /// Handles session close for the worker bound to `session_id`: removes the whole copy when
    /// unchanged from its baseline, or removes only what it built and keeps its checkout when edits exist.
    async fn remove_build_for_session(&self, _session_id: &str, _cancel: &CancellationToken) -> Result<(), IsolationFailure> {
        Ok(())
    }
}
