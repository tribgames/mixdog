//! A failed `host/browser/*` call, mapped from the JSON-RPC error's `data.code` (`BROWSER_ENGINE_ERR_*`).

use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use mixdog_app_protocol_host::v2::browser_engine::BROWSER_ENGINE_ERR_DIALOG_BLOCKING;
use mixdog_app_protocol_host::v2::browser_engine::BROWSER_ENGINE_ERR_PAGE_GONE;
use mixdog_app_protocol_host::v2::browser_engine::BROWSER_ENGINE_ERR_PRECONDITION_FAILED;
use mixdog_app_protocol_host::v2::browser_engine::BROWSER_ENGINE_ERR_REFUSED;
use mixdog_app_protocol_host::v2::browser_engine::BROWSER_ENGINE_ERR_STALE_SNAPSHOT;
use mixdog_app_protocol_host::v2::browser_engine::BROWSER_ENGINE_ERR_USER_INPUT;
use mixdog_app_protocol_host::v2::browser_engine::BrowserDialogBlockingData;
use mixdog_app_protocol_host::v2::browser_engine::BrowserPendingDialog;
use mixdog_app_protocol_host::v2::browser_engine::BrowserPreconditionFailedData;
use mixdog_app_protocol_host::v2::browser_engine::BrowserPreconditionReason;
use mixdog_app_protocol_host::v2::browser_engine::BrowserRefusedErrorData;
use mixdog_app_protocol_host::v2::browser_engine::BrowserUserInputErrorData;
use mixdog_app_protocol_host::v2::browser_engine::PageFacts;
use mixdog_core_api::error::CoreError;
use mixdog_core_api::host::HostError;
use mixdog_core_api::host::lost_after_dispatch;
use serde::de::DeserializeOwned;
use serde_json::Value;

tokio::task_local! {
    /// The loss latch of the command being run ([`track_connection_loss`]).
    static LOST: Arc<AtomicBool>;
}

/// Records, for the command running on this task, that a request of it was handed to the host and its connection was lost before
/// the answer. Called where the loss is produced (the host lane, the typed host boundary), so a layer that swallows or words the
/// error afterwards cannot erase the fact. Outside a command (a background task) it records nothing.
pub fn note_connection_lost() {
    let _ = LOST.try_with(|lost| lost.store(true, Ordering::SeqCst));
}

/// Runs one command's work with a fresh latch and answers whether a loss was noted during it: the latch is per command, never
/// time-based.
pub async fn track_connection_loss<F: Future>(work: F) -> (F::Output, bool) {
    let lost = Arc::new(AtomicBool::new(false));
    let output = LOST.scope(lost.clone(), work).await;
    (output, lost.load(Ordering::SeqCst))
}

/// Why a host call produced no result. The variants named after a JSON-RPC code carry what that code's `data` carries.
#[derive(Debug, Clone, PartialEq)]
pub enum HostCallError {
    /// -32010: the page no longer matches what the call was decided against; `facts` are the page's current ones.
    PreconditionFailed { reason: BrowserPreconditionReason, facts: Box<PageFacts> },
    /// -32011: the page is closed, or its session ended.
    PageGone,
    /// -32012: the person holds the page, until `until` (epoch milliseconds) when the host knows.
    UserInput { until: Option<i64> },
    /// -32013: the snapshot the call named is not the page's current one.
    StaleSnapshot,
    /// -32014: a JavaScript dialog blocks the page.
    DialogBlocking { dialog: Box<BrowserPendingDialog> },
    /// -32015: the URL policy or the CDP allowlist refused it.
    Refused { reason: String },
    /// -32000 or any code of no meaning to the engine: the host's already redacted message.
    Failed { message: String },
    /// The caller's cancel ended the request first.
    Cancelled,
    /// No host serves the lane (none claimed, or it closed before answering).
    Unavailable { detail: String },
    /// The request was handed to the host and its connection was lost before the answer (`lost_after_dispatch`): the
    /// command may have run. Typed where it is known, never read back from text.
    ConnectionLost,
}

fn data_as<T: DeserializeOwned>(data: Option<&Value>) -> Option<T> {
    serde_json::from_value(data?.clone()).ok()
}

impl HostCallError {
    /// Map a JSON-RPC error answer. A `data` that does not parse as its code's shape degrades to `Failed` with the message:
    /// the code alone is never trusted to carry facts it does not.
    pub fn from_rpc(code: i64, message: &str, data: Option<&Value>) -> Self {
        let failed = || Self::Failed { message: message.to_string() };
        match i32::try_from(code) {
            Ok(BROWSER_ENGINE_ERR_PRECONDITION_FAILED) => match data_as::<BrowserPreconditionFailedData>(data) {
                Some(data) => Self::PreconditionFailed { reason: data.reason, facts: Box::new(data.facts) },
                None => failed(),
            },
            Ok(BROWSER_ENGINE_ERR_PAGE_GONE) => Self::PageGone,
            Ok(BROWSER_ENGINE_ERR_USER_INPUT) => Self::UserInput { until: data_as::<BrowserUserInputErrorData>(data).and_then(|data| data.until) },
            Ok(BROWSER_ENGINE_ERR_STALE_SNAPSHOT) => Self::StaleSnapshot,
            Ok(BROWSER_ENGINE_ERR_DIALOG_BLOCKING) => match data_as::<BrowserDialogBlockingData>(data) {
                Some(data) => Self::DialogBlocking { dialog: Box::new(data.dialog) },
                None => failed(),
            },
            Ok(BROWSER_ENGINE_ERR_REFUSED) => {
                Self::Refused { reason: data_as::<BrowserRefusedErrorData>(data).map_or_else(|| message.to_string(), |data| data.reason) }
            }
            _ => failed(),
        }
    }
}

impl From<HostError> for HostCallError {
    fn from(error: HostError) -> Self {
        match error {
            HostError::Rpc { code, message, data } => Self::from_rpc(code, &message, data.as_ref()),
            HostError::Core(CoreError::CapabilityUnavailable { detail, .. }) if &*detail == "cancelled" => Self::Cancelled,
            HostError::Core(CoreError::CapabilityUnavailable { detail, .. }) if lost_after_dispatch(&detail) => Self::ConnectionLost,
            HostError::Core(CoreError::CapabilityUnavailable { detail, .. }) => Self::Unavailable { detail: detail.to_string() },
            HostError::Core(other) => Self::Unavailable { detail: format!("{other:?}") },
        }
    }
}

impl fmt::Display for HostCallError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PreconditionFailed { reason, .. } => write!(out, "the page changed ({reason:?})"),
            Self::PageGone => out.write_str("the page is gone"),
            Self::UserInput { .. } => out.write_str("the person holds the page"),
            Self::StaleSnapshot => out.write_str("the snapshot is stale"),
            Self::DialogBlocking { .. } => out.write_str("a dialog blocks the page"),
            Self::Refused { reason } => write!(out, "refused: {reason}"),
            Self::Failed { message } => out.write_str(message),
            Self::Cancelled => out.write_str("cancelled"),
            Self::Unavailable { detail } => write!(out, "the browser host is unavailable: {detail}"),
            Self::ConnectionLost => out.write_str("the browser host connection was lost after the command was sent"),
        }
    }
}

impl std::error::Error for HostCallError {}

#[cfg(test)]
mod tests {
    use super::*;

    /// The latch is per command: a loss noted during one run is not seen by the next, and a note outside any command records nothing.
    #[tokio::test]
    async fn the_loss_latch_belongs_to_one_command() {
        note_connection_lost();
        let (_, first) = track_connection_loss(async { note_connection_lost() }).await;
        let (_, second) = track_connection_loss(async {}).await;
        assert!(first);
        assert!(!second);
    }

    /// A loss after the hand-over is typed as such; a method the claimant does not serve, no claimant, and a host's own message
    /// that merely reads like a loss are not.
    #[test]
    fn only_a_loss_after_the_hand_over_is_a_connection_loss() {
        let unavailable = |detail: &str| HostError::Core(CoreError::CapabilityUnavailable { capability: "desktopHost".into(), detail: detail.into() });
        assert_eq!(HostCallError::from(unavailable("claimantClosed")), HostCallError::ConnectionLost);
        assert_eq!(HostCallError::from(unavailable("timedOut")), HostCallError::ConnectionLost);
        assert_eq!(HostCallError::from(unavailable("unsupportedMethod")), HostCallError::Unavailable { detail: "unsupportedMethod".into() });
        assert_eq!(HostCallError::from(unavailable("noClaimant")), HostCallError::Unavailable { detail: "noClaimant".into() });
        let thrown = HostCallError::Failed { message: "the browser host is unavailable: claimantClosed".into() };
        assert_ne!(thrown, HostCallError::ConnectionLost);
    }
}
