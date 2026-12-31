//! The two seams between the exec flow and the core it runs on. The core is the exec's own
//! in-process one, started on the pristine root and spoken to over the app protocol like any other
//! client; the composition root implements these (it alone knows how a core is assembled).

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_acp::preset::AgentPreset;
use mixdog_app_server_client::api::ThreadReducer;
use mixdog_rt::CancellationToken;
use serde_json::Value;

use super::boundary::Boundary;

/// A command that still runs and no model waits for, taken out of its session. It ends with this process unless it is left.
#[async_trait]
pub trait Unawaited: Send + Sync {
    /// What a person is shown it as.
    fn shown(&self) -> &str;

    /// Lets it go on after this process: the artifact the caller asked for may be its server. `record` keeps the processes given to
    /// it, as `mixdog_spawn::left::still_run` takes them, before it is let go. `None`: it has ended. After an error it is still to
    /// be ended.
    fn leave(&self, record: &mut dyn FnMut(&str) -> std::io::Result<()>) -> Result<Option<Left>, String>;

    async fn end(&self);
}

/// A command left running.
pub struct Left {
    /// What to end it by.
    pub pids: Vec<u32>,
    /// The folder it may be using: its session's scratch folder.
    pub folder: Option<PathBuf>,
}

/// One connection to the exec's core.
#[async_trait]
pub trait CoreSession: Send + Sync {
    /// One protocol request (a mutation carries a fresh op id); the failure is the rendered error.
    async fn call(&self, method: &str, params: Value) -> Result<Value, String>;

    /// Resolves with the reason once the connection is gone for good.
    async fn lost(&self) -> String;

    /// Closes the session: the connection, then everything still in flight to disk (agent trace,
    /// session log) and the usage ledger, so the root can be removed. Ends every command that still runs and was not
    /// taken out ([`Self::take_unawaited`]).
    async fn close(&self) -> Result<(), String>;

    /// Before a normal end's `close`: the commands that still run and no model waits for, which `close` then does not end.
    fn take_unawaited(&self) -> Vec<Box<dyn Unawaited>>;

    /// Stops the services the run itself started (extension host, child daemons).
    async fn stop_services(&self) -> Result<(), String>;
}

#[async_trait]
pub trait CoreLauncher: Send + Sync {
    /// The ACP agents the core it starts runs: a route on one's provider is that agent's.
    fn agent_presets(&self) -> &[AgentPreset];

    /// Starts the core on `boundary` and connects to it; `feed` is the thread reducer of the
    /// connection, which sees every notification of the run's thread. `interrupt` ends the startup's
    /// slow waits; the call still returns only once what it started is given back or connected.
    async fn launch(&self, boundary: &Boundary, feed: Arc<dyn ThreadReducer>, interrupt: CancellationToken) -> Result<Arc<dyn CoreSession>, String>;
}
