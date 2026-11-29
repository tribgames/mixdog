//! One error type for the memory services. `Rejected` carries the exact
//! user-facing sentence a tool call shows; every other variant is an
//! infrastructure failure whose text is for logs.

use std::time::Duration;

use thiserror::Error;

/// The step an opening of the memory database has reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpeningPhase {
    /// The PostgreSQL runtime is downloaded and unpacked.
    Installing,
    /// `initdb` makes the cluster.
    Creating,
    /// A postmaster is started, or one another starter began is waited for.
    Starting,
    /// A postmaster replays its log after an unclean shutdown, refusing every session until it is done.
    Recovering,
    /// The schemas are made or migrated.
    Preparing,
}

impl OpeningPhase {
    pub fn name(self) -> &'static str {
        match self {
            Self::Installing => "installing",
            Self::Creating => "creating",
            Self::Starting => "starting",
            Self::Recovering => "recovering",
            Self::Preparing => "preparing",
        }
    }

    /// The stable code a use refused while the opening is at this step gets.
    pub fn code(self) -> &'static str {
        match self {
            Self::Installing => "MEMORY_RUNTIME_INSTALLING",
            Self::Creating => "MEMORY_RUNTIME_CREATING",
            Self::Starting => "MEMORY_RUNTIME_STARTING",
            Self::Recovering => "MEMORY_RUNTIME_RECOVERING",
            Self::Preparing => "MEMORY_RUNTIME_PREPARING",
        }
    }
}

impl std::fmt::Display for OpeningPhase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Debug, Error)]
pub enum MemoryError {
    /// A request the caller must change. The text is shown to the model verbatim.
    #[error("{0}")]
    Rejected(String),
    #[error("postgres: {0}")]
    Pg(#[from] tokio_postgres::Error),
    #[error("postgres pool: {0}")]
    Pool(String),
    #[error("postgres runtime: {0}")]
    Runtime(String),
    #[error("embedding: {0}")]
    Embedding(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("cancelled")]
    Cancelled,
    /// The opening a use waited for was still running when the use's wait ended: its step and how long it had run.
    #[error("memory runtime is starting (phase: {phase}, {} s)", .elapsed.as_secs())]
    Starting { phase: OpeningPhase, elapsed: Duration },
    /// A path PostgreSQL cannot be handed intact: why, and what the user can do. No retry changes it.
    #[error("{0}")]
    UnsupportedPath(String),
    /// More than one step of a stop failed (Node's `AggregateError(failures, 'memory service shutdown failed')`,
    /// `memory-service-lifecycle.mjs:96`): every failure, in the order the steps ran.
    #[error("memory service shutdown failed")]
    Shutdown(Vec<MemoryError>),
}

impl MemoryError {
    pub fn rejected(text: impl Into<String>) -> Self {
        Self::Rejected(text.into())
    }

    /// The sentence a tool call reports for this failure.
    pub fn message(&self) -> String {
        match self {
            Self::Rejected(text) | Self::Embedding(text) => text.clone(),
            other => other.to_string(),
        }
    }
}

impl From<deadpool_postgres::PoolError> for MemoryError {
    fn from(error: deadpool_postgres::PoolError) -> Self {
        match error {
            // A new connection the pool's own proof refused (`build_pool`): the proof's text is the failure.
            deadpool_postgres::PoolError::PostCreateHook(deadpool_postgres::HookError::Message(why)) => Self::Pool(why.into_owned()),
            error => Self::Pool(error.to_string()),
        }
    }
}

pub type Result<T, E = MemoryError> = std::result::Result<T, E>;
