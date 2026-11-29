//! The one login-flow mechanism (DS §5.4): GitHub (`gh auth`), provider
//! OAuth and MCP OAuth. A flow's progress is the scoped feed
//! `login:<flowId>`; [`LoginSession::state`] is the snapshot for reconnects.

use std::time::SystemTime;

use async_trait::async_trait;

use mixdog_protocol::ProviderId;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum LoginTarget {
    Github,
    Provider(ProviderId),
    McpServer(String),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum LoginFailure {
    /// The authorization server refused (definitive).
    Denied,
    /// Device code or authorization request expired (provider-stated expiry).
    Expired,
    /// The login program is missing (e.g. no `gh`).
    Unavailable {
        capability: String,
    },
    Failed {
        code: String,
        message: String,
    },
    /// The provider requires the user to verify the account on `url` before
    /// signing in again (Antigravity `VALIDATION_REQUIRED`, from the
    /// response's structured details).
    VerificationRequired {
        url: String,
        account: Option<String>,
    },
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum LoginState {
    Starting,
    DeviceCode {
        user_code: String,
        verification_uri: String,
        expires_at: Option<SystemTime>,
    },
    /// Open this URL; the loopback callback or a pasted code completes it.
    Authorize {
        url: String,
        /// For a browser on another machine: this URL ends on a page showing a
        /// code to paste (`LoginInput::AuthorizationCode`) instead of the
        /// loopback redirect. `None` where the provider has no such page.
        manual_url: Option<String>,
    },
    Waiting,
    Done {
        account: Option<String>,
    },
    Failed(LoginFailure),
    Cancelled,
}

impl LoginState {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Done { .. } | Self::Failed(_) | Self::Cancelled)
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum LoginInput {
    /// Code pasted by the user for flows without a loopback callback.
    AuthorizationCode(String),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum LoginError {
    /// Another flow for the same target is running.
    Busy,
    InputNotExpected,
    Finished,
    Failed(LoginFailure),
}

impl std::fmt::Display for LoginFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Denied => f.write_str("authorization denied"),
            Self::Expired => f.write_str("authorization expired"),
            Self::Unavailable { capability } => write!(f, "{capability} is unavailable"),
            Self::Failed { message, code } => {
                if !message.is_empty() {
                    f.write_str(message)
                } else if !code.is_empty() {
                    write!(f, "sign-in failed ({code})")
                } else {
                    f.write_str("sign-in failed")
                }
            }
            Self::VerificationRequired { url, .. } => write!(f, "verify the account at {url}"),
        }
    }
}

impl std::error::Error for LoginFailure {}

impl std::fmt::Display for LoginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy => f.write_str("another sign-in is already in progress"),
            Self::InputNotExpected => f.write_str("sign-in input is not expected right now"),
            Self::Finished => f.write_str("sign-in has already finished"),
            Self::Failed(failure) => failure.fmt(f),
        }
    }
}

impl std::error::Error for LoginError {}

/// One running flow, registered by the core under a `LoginFlowId`.
#[async_trait]
pub trait LoginSession: Send + Sync {
    /// Snapshot for reconnects (`*/login/status`).
    fn state(&self) -> LoginState;
    /// The state the start produced (the page to open, the device code), kept whatever the flow has moved on to since:
    /// a login spawned by `start` can already be waiting when its caller reads the session.
    fn started(&self) -> LoginState {
        self.state()
    }
    /// Next state change; `None` after the terminal state was delivered.
    async fn next(&self) -> Option<LoginState>;
    async fn provide(&self, input: LoginInput) -> Result<(), LoginError>;
    /// Ends the flow (kills a `gh` child, closes the loopback listener); the
    /// next state is `Cancelled` unless the flow already ended.
    fn cancel(&self);
    /// Whether the sign-in began as a device code (fixed when the flow was created, whatever state it is in now):
    /// its deadline is the provider's device one, not the browser callback's.
    fn device_code(&self) -> bool {
        false
    }
    /// Resolves once the flow has ended and released what it held (its flow slot, its callback port), so a newer
    /// login of the provider can start. Flows with nothing to release are released at once.
    async fn released(&self) {}
}

#[async_trait]
pub trait LoginFlow: Send + Sync {
    fn target(&self) -> &LoginTarget;
    async fn start(&self) -> Result<Box<dyn LoginSession>, LoginError>;
}
