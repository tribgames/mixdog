//! `CoreError`: the semantic error of every core operation across the seams (P §10,
//! SPEC §4.4). It has no wire shape: `mixdog-app-server` converts it to the protocol's
//! error data in exactly one place.

use std::fmt;
use std::sync::Arc;

use bytes::Bytes;
use mixdog_protocol::BlobDigest;
use mixdog_protocol::DomainErrorDetail;
use mixdog_protocol::Origin;

use crate::handle::DrainReason;
use crate::ids::ItemId;
use crate::ids::OpId;
use crate::ids::QueuedId;
use crate::ids::ServerRequestId;
use crate::ids::ThreadId;
use crate::ids::TurnId;

pub mod stored;

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum CoreError {
    ServerShuttingDown {
        drain_reason: DrainReason,
    },
    CoreMigrating {
        kind: Arc<str>,
        done: u64,
        total: u64,
    },
    ThreadNotFound {
        thread_id: ThreadId,
    },
    ThreadClosing {
        thread_id: ThreadId,
    },
    TurnNotActive {
        thread_id: ThreadId,
        turn_id: Option<TurnId>,
    },
    ItemNotFound {
        thread_id: ThreadId,
        item_id: ItemId,
    },
    QueuedEntryNotFound {
        thread_id: ThreadId,
        queued_id: QueuedId,
    },
    PreconditionFailed {
        precondition: Precondition,
    },
    PermissionDenied {
        method: Arc<str>,
        origin: Origin,
    },
    CapabilityUnavailable {
        capability: Arc<str>,
        detail: Arc<str>,
    },
    OpFenced {
        op_id: OpId,
    },
    /// Answer to work racing the close of its connection or subscription; never reaches the
    /// wire.
    ConnectionClosed,
    InvalidParams {
        path: Arc<str>,
        expected: Arc<str>,
    },
    OpIdConflict {
        op_id: OpId,
    },
    OpIdExpired {
        op_id: OpId,
        watermark: Arc<str>,
    },
    OpIdRequired,
    CursorInvalidated {
        thread_id: ThreadId,
        history_rev: u64,
    },
    InputTooLarge {
        limit: u64,
    },
    Internal {
        incident_id: Arc<str>,
    },
    BarrierFailed {
        scope: Arc<str>,
        io_kind: Arc<str>,
    },
    StorageIndeterminate {
        scope: Arc<str>,
    },
    /// The boot storage probe failed; reported by the core's lifecycle, never by a request.
    StorageUnsupported {
        op: Arc<str>,
        os_error: Arc<str>,
    },
    ExternalOutcomeUnknown {
        op_id: OpId,
        effect: Arc<str>,
        target: Arc<str>,
    },
    ProviderError {
        provider: Arc<str>,
        status: Option<u16>,
        kind: Arc<str>,
    },
    Cancelled {
        by: Arc<str>,
    },
    StoreDamaged {
        thread_id: ThreadId,
        file_no: u64,
        offset: u64,
    },
    ItemTooLarge {
        limit: u64,
    },
    CatalogRebuilding {
        done: u64,
        total: u64,
    },
    /// The blob was never stored or was collected.
    BlobNotFound {
        digest: BlobDigest,
    },
    BlobCorrupt {
        digest: BlobDigest,
    },
    /// A failure of a domain operation, as Node's error carries it: `code` is the domain's
    /// stable code (for example `WORKTREE_DIRTY`), absent when the failure has none (Node's
    /// plain `Error`); `message` is Node's `error.message`; `detail` is the optional
    /// structured hint, never message text.
    DomainError {
        domain: Arc<str>,
        code: Option<Arc<str>>,
        message: Option<Arc<str>>,
        detail: Option<Box<DomainErrorDetail>>,
    },
    InvalidServerRequestResponse {
        request_id: ServerRequestId,
        detail: Arc<str>,
    },
    /// A thread's durability window is full (R7).
    WindowFull {
        thread_id: ThreadId,
    },
    /// A bounded core queue (actor control lane or inbox, steer queue, executor lane) is full.
    QueueFull {
        queue: Arc<str>,
    },
}

/// The compare-and-set check that failed (P §10 `preconditionFailed{expected, actual}`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Precondition {
    /// File content (`projectFs/writeText{expectedContent}`); `None` is an absent file.
    Content { expected: Option<Bytes>, actual: Option<Bytes> },
    /// Idle delete (`thread/delete{ifIdle:{lastUsedAt}}`), milliseconds since the Unix epoch.
    LastUsedAt { expected: i64, actual: i64 },
    /// An opaque revision token (`indexRevision`, …).
    Revision { expected: Arc<str>, actual: Arc<str> },
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ServerShuttingDown { .. } => f.write_str("server is shutting down"),
            Self::CoreMigrating { kind, done, total } => write!(f, "migrating {kind} ({done}/{total})"),
            Self::ThreadNotFound { .. } => f.write_str("conversation not found"),
            Self::ThreadClosing { .. } => f.write_str("conversation is closing"),
            Self::TurnNotActive { .. } => f.write_str("no active turn"),
            Self::ItemNotFound { .. } => f.write_str("message item not found"),
            Self::QueuedEntryNotFound { .. } => f.write_str("queued entry not found"),
            Self::PreconditionFailed { .. } => f.write_str("precondition failed"),
            Self::PermissionDenied { method, .. } => write!(f, "permission denied for {method}"),
            Self::CapabilityUnavailable { capability, detail } => {
                if detail.is_empty() {
                    write!(f, "{capability} is unavailable")
                } else {
                    write!(f, "{capability} is unavailable: {detail}")
                }
            }
            Self::OpFenced { .. } => f.write_str("operation was superseded"),
            Self::ConnectionClosed => f.write_str("connection closed"),
            Self::InvalidParams { path, expected } => write!(f, "invalid {path}: expected {expected}"),
            Self::OpIdConflict { .. } => f.write_str("conflicting operation id"),
            Self::OpIdExpired { .. } => f.write_str("operation id has expired"),
            Self::OpIdRequired => f.write_str("operation id is required"),
            Self::CursorInvalidated { .. } => f.write_str("history cursor is no longer valid"),
            Self::InputTooLarge { limit } => write!(f, "input exceeds the {limit}-byte limit"),
            Self::Internal { incident_id } => write!(f, "internal error (incident {incident_id})"),
            Self::BarrierFailed { scope, io_kind } => write!(f, "storage barrier failed in {scope} ({io_kind})"),
            Self::StorageIndeterminate { scope } => write!(f, "storage state is indeterminate in {scope}"),
            Self::StorageUnsupported { op, os_error } => write!(f, "storage operation {op} is unsupported: {os_error}"),
            Self::ExternalOutcomeUnknown { effect, target, .. } => write!(f, "outcome of {effect} on {target} is unknown"),
            Self::ProviderError { status: Some(status), kind, .. } => write!(f, "provider error ({kind}, HTTP {status})"),
            Self::ProviderError { status: None, kind, .. } => write!(f, "provider error ({kind})"),
            Self::Cancelled { by } => {
                if by.is_empty() {
                    f.write_str("cancelled")
                } else {
                    write!(f, "cancelled by {by}")
                }
            }
            Self::StoreDamaged { .. } => f.write_str("conversation store is damaged"),
            Self::ItemTooLarge { limit } => write!(f, "item exceeds the {limit}-byte limit"),
            Self::CatalogRebuilding { done, total } => write!(f, "rebuilding catalog ({done}/{total})"),
            Self::BlobNotFound { .. } => f.write_str("attachment not found"),
            Self::BlobCorrupt { .. } => f.write_str("attachment is corrupt"),
            Self::DomainError { message: Some(message), .. } => f.write_str(message),
            Self::DomainError { code: Some(code), domain, .. } => write!(f, "{domain} error: {code}"),
            Self::DomainError { domain, .. } => write!(f, "{domain} error"),
            Self::InvalidServerRequestResponse { detail, .. } => write!(f, "invalid response: {detail}"),
            Self::WindowFull { .. } => f.write_str("conversation write queue is full; try again shortly"),
            Self::QueueFull { .. } => f.write_str("request queue is full; try again shortly"),
        }
    }
}

impl std::error::Error for CoreError {}

impl From<mixdog_rt::LaneFull> for CoreError {
    fn from(full: mixdog_rt::LaneFull) -> Self {
        CoreError::QueueFull { queue: full.lane.name().into() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_uses_human_text_not_debug_struct_syntax() {
        let queue_full = CoreError::QueueFull { queue: "io-interactive".into() };
        let shown = queue_full.to_string();
        assert!(!shown.contains("QueueFull"), "must not leak Debug syntax: {shown}");
        assert!(!shown.contains("io-interactive"), "must not leak internal lane id: {shown}");
        assert_eq!(shown, "request queue is full; try again shortly");
    }
}
