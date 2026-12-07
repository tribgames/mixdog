//! Closed set of MCP/connector failure codes reported to clients.
//! Clients map these codes to localized one-line notices; the message stays diagnostic detail.

use crate::config::ConfigError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpErrorCode {
    NameRequired,
    CommandOrUrlRequired,
    InvalidUrl,
    UrlCredentials,
    InsecureUrl,
    InsecureWebSocketUrl,
    InvalidTimeout,
    NotConfigured,
    NameTaken,
    PluginManaged,
    Disabled,
    NoOAuth,
    NotSignedIn,
    MultipleAccounts,
    UnknownConnector,
    ApiKeyRequired,
    GmailAddressInvalid,
    GmailPasswordInvalid,
    GmailPasswordRejected,
    GmailAppPasswordUnavailable,
    GmailNetworkError,
    GmailPasswordMissing,
    GmailAuthFailed,
    ScopeClosed,
    InvalidConfig,
    PluginNotRegistered,
    PluginNoServers,
    LoginTimedOut,
    LoginNotPending,
    LoginNotCompleted,
    LoginNotFound,
    ScopeNotGranted,
    InvalidCallback,
    CredentialStore,
    SessionUnavailable,
    ProbeTimeout,
    ProbeUnreachable,
    ProbeNoOAuth,
}

impl McpErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NameRequired => "MCP_NAME_REQUIRED",
            Self::CommandOrUrlRequired => "MCP_COMMAND_OR_URL_REQUIRED",
            Self::InvalidUrl => "MCP_INVALID_URL",
            Self::UrlCredentials => "MCP_URL_CREDENTIALS",
            Self::InsecureUrl => "MCP_INSECURE_URL",
            Self::InsecureWebSocketUrl => "MCP_INSECURE_WEBSOCKET_URL",
            Self::InvalidTimeout => "MCP_INVALID_TIMEOUT",
            Self::NotConfigured => "MCP_NOT_CONFIGURED",
            Self::NameTaken => "MCP_NAME_TAKEN",
            Self::PluginManaged => "MCP_PLUGIN_MANAGED",
            Self::Disabled => "MCP_DISABLED",
            Self::NoOAuth => "MCP_NO_OAUTH",
            Self::NotSignedIn => "MCP_NOT_SIGNED_IN",
            Self::MultipleAccounts => "MCP_MULTIPLE_ACCOUNTS",
            Self::UnknownConnector => "MCP_UNKNOWN_CONNECTOR",
            Self::ApiKeyRequired => "MCP_API_KEY_REQUIRED",
            Self::GmailAddressInvalid => "MCP_GMAIL_ADDRESS_INVALID",
            Self::GmailPasswordInvalid => "MCP_GMAIL_PASSWORD_INVALID",
            Self::GmailPasswordRejected => "MCP_GMAIL_PASSWORD_REJECTED",
            Self::GmailAppPasswordUnavailable => "MCP_GMAIL_APP_PASSWORD_UNAVAILABLE",
            Self::GmailNetworkError => "MCP_GMAIL_NETWORK_ERROR",
            Self::GmailPasswordMissing => "MCP_GMAIL_PASSWORD_MISSING",
            Self::GmailAuthFailed => "MCP_GMAIL_AUTH_FAILED",
            Self::ScopeClosed => "MCP_SCOPE_CLOSED",
            Self::InvalidConfig => "MCP_INVALID_CONFIG",
            Self::PluginNotRegistered => "MCP_PLUGIN_NOT_REGISTERED",
            Self::PluginNoServers => "MCP_PLUGIN_NO_SERVERS",
            Self::LoginTimedOut => "MCP_LOGIN_TIMED_OUT",
            Self::LoginNotPending => "MCP_LOGIN_NOT_PENDING",
            Self::LoginNotCompleted => "MCP_LOGIN_NOT_COMPLETED",
            Self::LoginNotFound => "MCP_LOGIN_NOT_FOUND",
            Self::ScopeNotGranted => "MCP_SCOPE_NOT_GRANTED",
            Self::InvalidCallback => "MCP_INVALID_CALLBACK",
            Self::CredentialStore => "MCP_CREDENTIAL_STORE",
            Self::SessionUnavailable => "MCP_SESSION_UNAVAILABLE",
            Self::ProbeTimeout => "MCP_PROBE_TIMEOUT",
            Self::ProbeUnreachable => "MCP_PROBE_UNREACHABLE",
            Self::ProbeNoOAuth => "MCP_PROBE_NO_OAUTH",
        }
    }

    pub const fn from_config_error(error: &ConfigError) -> Option<Self> {
        match error {
            ConfigError::InvalidUrl => Some(Self::InvalidUrl),
            ConfigError::UrlCredentials => Some(Self::UrlCredentials),
            ConfigError::InsecureUrl => Some(Self::InsecureUrl),
            ConfigError::InsecureWebSocketUrl => Some(Self::InsecureWebSocketUrl),
            ConfigError::MissingCommand | ConfigError::MissingUrl(_) => Some(Self::CommandOrUrlRequired),
            _ => None,
        }
    }
}

/// An MCP service failure carrying an optional structured code beside its diagnostic message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpFailure {
    pub code: Option<McpErrorCode>,
    pub message: String,
}

impl McpFailure {
    pub fn coded(code: McpErrorCode, message: impl Into<String>) -> Self {
        Self { code: Some(code), message: message.into() }
    }

    pub fn plain(message: impl Into<String>) -> Self {
        Self { code: None, message: message.into() }
    }

    /// A failed sign-in (`LoginFailure::Failed`): its code is the reason, its message the diagnostic.
    pub fn of_login(code: &str, message: impl Into<String>) -> Self {
        let code = match code {
            "loginFailed" => Some(McpErrorCode::LoginNotCompleted),
            "scopeNotGranted" => Some(McpErrorCode::ScopeNotGranted),
            "invalidCallback" => Some(McpErrorCode::InvalidCallback),
            "reauthenticationRequired" => Some(McpErrorCode::NotSignedIn),
            "store" => Some(McpErrorCode::CredentialStore),
            _ => None,
        };
        Self { code, message: message.into() }
    }
}

impl std::fmt::Display for McpFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for McpFailure {}

impl From<ConfigError> for McpFailure {
    fn from(error: ConfigError) -> Self {
        let code = McpErrorCode::from_config_error(&error);
        Self { code, message: error.to_string() }
    }
}

impl From<String> for McpFailure {
    fn from(message: String) -> Self {
        Self::plain(message)
    }
}

impl From<&str> for McpFailure {
    fn from(message: &str) -> Self {
        Self::plain(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_typed_config_errors_and_leaves_plain_messages_uncoded() {
        assert_eq!(McpFailure::from(ConfigError::UrlCredentials).code, Some(McpErrorCode::UrlCredentials));
        assert_eq!(McpFailure::from(ConfigError::InsecureUrl).code, Some(McpErrorCode::InsecureUrl));
        assert_eq!(McpFailure::from(ConfigError::InsecureWebSocketUrl).code, Some(McpErrorCode::InsecureWebSocketUrl));
        assert_eq!(McpFailure::from(ConfigError::InvalidUrl).code, Some(McpErrorCode::InvalidUrl));
        assert_eq!(McpFailure::from(ConfigError::MissingCommand).code, Some(McpErrorCode::CommandOrUrlRequired));
        assert_eq!(McpFailure::plain("unexpected internal error").code, None);
        assert_eq!(McpFailure::from("MCP server not configured: linear").code, None);
        let coded = McpFailure::coded(McpErrorCode::NotConfigured, "MCP server not configured: linear");
        assert_eq!(coded.code.map(McpErrorCode::as_str), Some("MCP_NOT_CONFIGURED"));
        assert_eq!(coded.to_string(), "MCP server not configured: linear");
    }
}
