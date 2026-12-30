//! What `server-ensure` needs from the machine it runs on. The composition root implements
//! these over the process table, the discovery file, the control client and the detached
//! launcher; tests use recorders.

use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use serde::Serialize;

use super::error::EnsureError;
use crate::control::api::ReplacementBuild;
use crate::lifecycle::DiscoveryPhase;
use crate::lifecycle::RunningWork;
use crate::lifecycle::StopReason;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessImage {
    pub pid: u32,
    /// The executable the process runs from.
    pub image: PathBuf,
}

/// `path` lies under dir. Windows paths are case-insensitive and the OS may
/// report the \\?\ form of the same path.
pub(crate) fn lies_under(path: &Path, dir: &Path) -> bool {
    #[cfg(windows)]
    {
        let plain = |path: &Path| PathBuf::from(path.to_string_lossy().trim_start_matches(r"\\?\").to_lowercase());
        plain(path).starts_with(plain(dir))
    }
    #[cfg(not(windows))]
    path.starts_with(dir)
}

impl ProcessImage {
    /// The executable lives under dir ([`lies_under`]).
    pub fn within(&self, dir: &Path) -> bool {
        lies_under(&self.image, dir)
    }
}

pub trait EnsureHost {
    /// `$HOME` of the user running the program: `~/.mixdog-remote` lives there.
    fn home(&self) -> PathBuf;
    fn uid(&self) -> u32;
    fn hostname(&self) -> String;
    fn process_alive(&self, pid: u32) -> bool;
    /// Every process's executable; `None` when they cannot be listed. An unanswered question
    /// is never evidence that a directory is unused, so garbage collection then removes
    /// nothing.
    fn process_images(&self) -> Option<Vec<ProcessImage>>;
    fn now_ms(&self) -> u64;
    /// Lets another installer finish: the install lock is a directory lock shared with 1.4.5
    /// installers and has no notification.
    fn pause(&self, duration: Duration);
}

/// A core found through discovery on this server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerCore {
    pub pid: u32,
    pub version: String,
    pub build: String,
    pub instance_id: String,
    pub state: DiscoveryPhase,
    /// As this process reads it: what the file records may be by another clock (`discovery::running_core`).
    pub process_start_time: String,
    pub control_port: u16,
    /// The core runs models through the desktop's model proxy (discovery ndpoints.modelProxy).
    #[serde(skip)]
    pub model_proxy: bool,
    #[serde(skip)]
    pub token: String,
    /// The discovery file as read; the desktop parses it itself (LR §4).
    #[serde(skip)]
    pub raw: String,
}

/// The reply of `stop` on a core: the drain it is in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DrainReport {
    pub drain_id: String,
    pub running: Vec<RunningWork>,
    pub confirm_token: String,
}

/// How a launched core ended its boot, as far as `server-ensure` waits for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreReport {
    /// Discovery names the launched process in a state past `booting`.
    Reached(ServerCore),
    /// The launched process exited before discovery named it.
    Exited { status: Option<i32> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub exe: PathBuf,
    pub args: Vec<String>,
    /// The runtime root, Mixdog home and data dir of the desktop-managed core, kept apart from
    /// a core of the user's own install.
    pub env: Vec<(String, String)>,
    /// Variables the core must not inherit from the launching session (Node deletes
    /// `MIXDOG_MODEL_PROXY` for the server's own logins, `remote-install-daemon.ts:220`).
    pub env_remove: Vec<String>,
    pub log: PathBuf,
}

/// The server's core: discovery, the management path, the process.
pub trait CoreAccess {
    /// The core named by discovery whose process is alive and that announces a `core` block.
    /// A 1.4.5 daemon has none; the starting core waits for it (LR §3.1 `waitExit`).
    fn discovery(&self) -> Result<Option<ServerCore>, EnsureError>;
    /// `GET /mgmt/status` answered by the core discovery names (the same `instanceId`): Node's proof of a daemon to reuse,
    /// its `/health` answered as the pid daemon.json names (`remote-install-daemon.ts` `readDaemonState`).
    fn answers(&self, core: &ServerCore) -> bool;
    /// `POST /mgmt/hold{on}`. A core that accepts it and stays silent is an error: nothing is stopped.
    fn hold(&self, core: &ServerCore, on: bool) -> Result<(), EnsureError>;
    /// `POST /mgmt/stop{whenIdle, reason}`: idempotent on a core already draining. `None` when the core accepted the
    /// request and stayed silent past the stop limit (Node's `daemonRequest` resolving `null`).
    /// A replacement names the build that replaces the core (`replacement`); any other stop passes `None`.
    fn stop_when_idle(&self, core: &ServerCore, reason: StopReason, replacement: Option<&ReplacementBuild>) -> Result<Option<DrainReport>, EnsureError>;
    /// `POST /mgmt/stop{abortConfirmed, reason, confirmToken}`: whether the core answered it (see `stop_when_idle`).
    fn stop_confirmed(&self, core: &ServerCore, reason: StopReason, confirm_token: &str, replacement: Option<&ReplacementBuild>) -> Result<bool, EnsureError>;
    /// Blocks until the OS reports the process (pid and start time) gone.
    fn wait_exit(&self, core: &ServerCore) -> Result<(), EnsureError>;
    /// Node's `terminateProcess` for a core that stayed silent on its stop: SIGTERM, the grace, then SIGKILL.
    fn terminate(&self, core: &ServerCore) -> Result<(), EnsureError>;
    /// Starts the core detached from this process's lifetime.
    fn launch(&self, launch: &Launch) -> Result<(), EnsureError>;
    /// Blocks until discovery names the launched core past `booting`, or it exits.
    fn await_core(&self) -> Result<CoreReport, EnsureError>;
    /// Blocks until `core`, which an earlier run started and discovery shows still booting or migrating, has settled
    /// (the same state-based success and bound as `await_core`), or its process is gone (`Exited`). `since` is when
    /// the attempt began waiting: the bound runs from it across every instance waited for.
    fn await_serving(&self, core: &ServerCore, since: std::time::Instant) -> Result<CoreReport, EnsureError>;
}
