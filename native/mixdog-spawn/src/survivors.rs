//! The descendants a command leaves running after its root process ended: seen in the job object
//! (Windows) or by identity in the process table (Linux, macOS), and reported gone by the operating
//! system's own events where it has them (the job's "no active processes" message, one pidfd per
//! survivor), by a re-check every 5 s where it has not.
//!
//! `mixdog-tools` implements its `SurvivorWatch` trait over [`ProcessSurvivors`] (the trait
//! lives there, and that crate already depends on this one), method for method:
//! `survivors` → [`ProcessSurvivors::survivors`], `wait_gone` → [`ProcessSurvivors::wait_gone`],
//! `kill` → [`ProcessSurvivors::kill`].

use mixdog_protocol::ProcessHandle;
use tokio_util::sync::CancellationToken;

use crate::contain::Containment;
use crate::contain::Seen;
use crate::contain::Waited;
use crate::manager::LocalProcessManager;
use crate::usage::TreeUse;

/// What a finished command left running.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SurvivorReport {
    /// Whether this process can still signal them.
    pub reachable: bool,
}

fn report(seen: Seen) -> Option<SurvivorReport> {
    match seen {
        Seen::Running { reachable } => Some(SurvivorReport { reachable }),
        Seen::Unknown => Some(SurvivorReport { reachable: false }),
        Seen::Gone => None,
    }
}

/// Survivor observation over one [`LocalProcessManager`]; cheap to clone.
#[derive(Clone)]
pub struct ProcessSurvivors {
    manager: LocalProcessManager,
}

impl ProcessSurvivors {
    pub fn new(manager: LocalProcessManager) -> Self {
        Self { manager }
    }

    /// The survivors of `handle`'s command. `None` when the handle is unknown, its root is still
    /// running, nothing outlived it, or the platform cannot watch them. A tree that could not be
    /// inspected is reported as survivors that cannot be signalled, never as none: unknown is not
    /// gone.
    pub fn survivors(&self, handle: &ProcessHandle) -> Option<SurvivorReport> {
        let (containment, root_ended) = self.manager.survivor_containment(handle)?;
        if !root_ended || !containment.watchable() {
            return None;
        }
        report(containment.observe())
    }

    /// Whether [`Self::left`] has to look at `handle`'s command: `false` when it left nothing, as far as that is known without a
    /// look. A command whose root has exited is asked for before that exit is recorded too. Never blocks.
    pub fn may_have_left(&self, handle: &ProcessHandle) -> bool {
        self.manager
            .survivor_containment(handle)
            .is_some_and(|(containment, ended)| (ended || self.manager.root_exited(handle)) && containment.watchable() && !containment.known_gone())
    }

    fn ended(&self, handle: &ProcessHandle) -> Option<std::sync::Arc<Containment>> {
        self.manager.survivor_containment(handle).filter(|(containment, ended)| *ended && containment.watchable()).map(|(containment, _)| containment)
    }

    /// What [`Self::survivors`] tells of each of `handles`, with the pid and name of each survivor that can be named, in no
    /// more detail than the system tells of it. All are looked at at once: on Linux and macOS over one read of the process
    /// table. Blocking.
    pub fn left(&self, handles: &[ProcessHandle]) -> Vec<Option<(SurvivorReport, Vec<(u32, String)>)>> {
        let trees: Vec<_> = handles.iter().map(|handle| self.ended(handle)).collect();
        Containment::left(&trees).into_iter().map(|(seen, named)| Some((report(seen)?, named))).collect()
    }

    /// `waitForShellDescendants`: `true` when the last survivor has ended (at once if none is left, or
    /// the handle is unknown), `false` when `abort` is raised first. An aborted wait confirms nothing:
    /// the survivors may still be running.
    pub async fn wait_gone(&self, handle: &ProcessHandle, abort: &CancellationToken) -> bool {
        match self.manager.survivor_containment(handle) {
            Some((containment, _)) => containment.wait_gone(abort).await == Waited::Gone,
            None => true,
        }
    }

    /// Ends them (`killShellDescendants`); `true` when a fresh look finds every one gone. This is the
    /// cancel's own schedule, apart from the passive observation of [`Self::wait_gone`], and a look
    /// that finds nothing left settles it at once.
    pub async fn kill(&self, handle: &ProcessHandle) -> bool {
        match self.manager.survivor_containment(handle) {
            Some((containment, _)) => containment.cancel().await,
            None => true,
        }
    }

    /// What the processes of each of `handles`' commands used since it started, those that ended included; `None` for one
    /// that is unknown or that the system does not tell of. Blocking.
    pub fn used(&self, handles: &[ProcessHandle]) -> Vec<Option<TreeUse>> {
        let trees: Vec<_> = handles.iter().map(|handle| self.manager.survivor_containment(handle).map(|(tree, _)| tree)).collect();
        Containment::used(&trees)
    }
}
