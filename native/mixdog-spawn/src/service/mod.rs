//! The domain services of the process layer: `process`, `terminal` and `system` (ports). They
//! sit on the one [`crate::LocalProcessManager`], answer the method table's requests, and own
//! the scoped feeds `process:<handle>` (a spawned process's output; a terminal tab's output) and
//! `ports`.
//!
//! Wire shapes the method table leaves to the owner (typed `JsonValue` there):
//! - `process/spawn` result `{processHandle, pid}`; its `owner` is `"internal"`, or an object with
//!   a `kind` of `tool{threadId,toolCallId}`, `terminalTab{tabId}`, `lsp{root,lang}`,
//!   `internal`; the same kinds as a single-key object work too.
//! - `terminal/ensure` options `{profile?, cwd?, cols?, rows?}`; result `{id, replay,
//!   sizeOwner, client, terminal}` and `terminal/attach` result the same (a tab that is not running answers `null`), where
//!   `sizeOwner` is `{cols, rows, own}` for the calling connection, or `null`, and `terminal` is `{core, incarnation}`
//!   (`terminal_json`): which terminal of the id, as the tab list and the terminal lane's `process/exited` name it too.
//! - Section `terminalActivity`: `{<tabId>: "idle"|"running"|"finished"}` (an unknown state is
//!   absent). Section `terminalTabs`: `[{id, shell, running, cwd, terminal, sizeOwner:{cols,rows,owner}}]`.
//! - Section `ports` on the scoped feed `ports`: the full list `[{port, addresses, process,
//!   pid}]`, published only when a sample differs from the previous one.

mod feeds;
mod process;
pub(crate) mod relay_buffer;
mod system;
mod terminal;

pub use feeds::ProcessFeeds;
pub use process::ProcessService;
pub use system::SystemService;
pub use terminal::TerminalService;
pub use terminal::TerminalServiceConfig;
pub use terminal::attached_reply;

use mixdog_core_api::call::Caller;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::domain::process::ProcessError;
use mixdog_core_api::domain::process::ProcessQueue;
use mixdog_core_api::error::CoreError;
use mixdog_core_api::ids::ConnectionId;
use serde::de::DeserializeOwned;

fn invalid_params(path: &str, expected: impl Into<String>) -> CoreError {
    CoreError::InvalidParams { path: path.into(), expected: expected.into().into() }
}

fn decode<T: DeserializeOwned>(params: &serde_json::Value) -> Result<T, CoreError> {
    serde_json::from_value(params.clone()).map_err(|error| invalid_params("params", error.to_string()))
}

/// The id a connection owns a terminal's size and a ports view under.
fn client_of(request: &CoreRequest) -> String {
    match &request.ctx.caller {
        Caller::Connection(id) => connection_key(*id),
        Caller::Internal(name) => (*name).to_owned(),
    }
}

fn connection_key(id: ConnectionId) -> String {
    id.to_string()
}

fn domain_error(domain: &str, code: &str) -> CoreError {
    CoreError::DomainError { domain: domain.into(), code: Some(code.into()), message: None, detail: None }
}

/// A process failure as the core's error: a missing program is a missing capability, a full queue
/// is `queueFull`, everything else a coded domain failure; a refused start's message names the program and the system's error.
fn process_failure(error: ProcessError) -> CoreError {
    match error {
        ProcessError::ProgramNotFound { program } => CoreError::CapabilityUnavailable { capability: program.into(), detail: "".into() },
        ProcessError::Overloaded { queue } => CoreError::QueueFull {
            queue: match queue {
                ProcessQueue::Spawn => "process-spawn",
                ProcessQueue::Input => "process-input",
            }
            .into(),
        },
        ProcessError::UnknownHandle => domain_error("process", "UNKNOWN_HANDLE"),
        ProcessError::HandleInUse => domain_error("process", "HANDLE_IN_USE"),
        ProcessError::PermissionDenied { program, os_code } => CoreError::DomainError {
            domain: "process".into(),
            code: Some("PERMISSION_DENIED".into()),
            message: Some(format!("the system refused to start {program}: {}", mixdog_core_api::domain::process::refusal_reason(os_code)).into()),
            detail: None,
        },
        ProcessError::StartUnended { program, pid, error, ending } => CoreError::DomainError {
            domain: "process".into(),
            code: Some("START_UNENDED".into()),
            message: Some(mixdog_core_api::domain::process::unended_start(&program, pid, &error, &ending).into()),
            detail: None,
        },
        // A wire owner never names a scope, so only an in-process computer helper is refused this way; it is a refusal to start.
        ProcessError::Revoked => domain_error("process", "PERMISSION_DENIED"),
        ProcessError::CleanupIncomplete => domain_error("process", "CLEANUP_INCOMPLETE"),
        ProcessError::LimitReached { .. } => domain_error("process", "LIMIT_REACHED"),
        ProcessError::NotPty => domain_error("process", "NOT_PTY"),
        ProcessError::StdinClosed => domain_error("process", "STDIN_CLOSED"),
        ProcessError::AlreadyExited => domain_error("process", "ALREADY_EXITED"),
        ProcessError::ReplayUnavailable { .. } => domain_error("process", "REPLAY_UNAVAILABLE"),
        ProcessError::InvalidArgument { reason } => CoreError::DomainError {
            domain: "process".into(),
            code: Some("INVALID_ARGUMENT".into()),
            message: Some(reason.into()),
            detail: None,
        },
        ProcessError::Io { .. } => domain_error("process", "IO"),
    }
}
