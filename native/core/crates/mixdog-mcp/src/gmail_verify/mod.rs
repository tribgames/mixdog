//! `GmailVerifier` as `src/runtime/connectors/gmail-app-password.mjs` verifies an app password:
//! one IMAP session on imap.gmail.com:993 and one SMTP check on smtp.gmail.com:465, both over
//! TLS from the first byte, each with a 20 s connection, 15 s greeting and 60 s socket timeout.
//! A failure becomes one fixed sentence per cause (`GMAIL_APP_PASSWORD_<CODE>: …`), followed by the
//! server's reply when it gave one; the password never appears in it.
//!
//! The server certificate is checked against Mozilla's bundled roots (Node's own list) and the
//! system's, so a machine whose store lacks a root still verifies and a company root still does.
//! Certificate failures carry Node's codes and the leading words of its messages (rustls does not
//! report OpenSSL's altnames detail or the "in certificate chain" wording). SMTP CRAM-MD5 is not
//! spoken: the servers are Gmail's, which does not offer it.

pub(crate) mod imap;
pub(crate) mod smtp;
#[cfg(test)]
pub(crate) mod tests;
pub(crate) mod wire;

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use regex::Regex;
use rustls::{ClientConfig, RootCertStore};

use crate::mcp_error_codes::McpErrorCode;
use crate::mcp_error_codes::McpFailure;
use crate::mcp_secrets::GmailVerifier;
pub(crate) use wire::Failure;
pub use wire::{Target, Timeouts};

/// One server to speak to.
pub(crate) struct Leg<'a> {
    pub target: &'a Target,
    pub tls: &'a Arc<ClientConfig>,
    pub timeouts: Timeouts,
}

/// `MESSAGES`: one fixed sentence per cause.
pub(crate) fn sentence(code: &str) -> &'static str {
    match code {
        "REJECTED" => "Google did not accept this address and app password.",
        "UNAVAILABLE" => {
            "Google refused app-password access for this account: app passwords need 2-Step Verification, and a Workspace admin can block them or IMAP."
        }
        "NETWORK" => "Couldn't reach Gmail. Check the network connection.",
        "MISSING" => "No Gmail app password is saved on this computer. Connect Gmail again with an app password.",
        _ => "Gmail refused the request.",
    }
}

/// `NETWORK_CODES`.
const NETWORK_CODES: [&str; 15] = [
    "ENOTFOUND",
    "EAI_AGAIN",
    "ECONNREFUSED",
    "ECONNRESET",
    "ETIMEDOUT",
    "EHOSTUNREACH",
    "ENETUNREACH",
    "EPIPE",
    "CONNECT_TIMEOUT",
    "GREETING_TIMEOUT",
    "UPGRADE_TIMEOUT",
    "NoConnection",
    "ESOCKET",
    "ECONNECTION",
    "EDNS",
];

// Gmail's answers when an app password cannot be used here, and when it was not accepted.
static UNAVAILABLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)application-specific password|web ?login required|WEBALERT|IMAP access is disabled|not enabled for IMAP|domain administrator|5\.7\.9|5\.7\.14",
    )
    .expect("a fixed pattern")
});
static REJECTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)AUTHENTICATIONFAILED|Invalid credentials|Username and Password not accepted|5\.7\.8").expect("a fixed pattern"));

// The status of an SMTP reply line (`534-5.7.14 `): a multiline reply is one text.
static REPLY_STATUS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{3}[ -](?:\d\.\d{1,3}\.\d{1,3}(?:\s+|$))?").expect("a fixed pattern"));
// The query of a URL in a reply: a sign-in link's carries a continuation token, which Gmail wraps across lines inside
// the brackets; a bracketed link ends at its `>`.
static BRACKETED_QUERY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<(https?://[^\s?#<>]*)[?#][^>]*(>|$)").expect("a fixed pattern"));
static URL_QUERY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(https?://[^\s?#<>"']*)[?#][^\s<>"')\]]*"#).expect("a fixed pattern"));

const DETAIL_CHARS: usize = 200;

/// Server text as the error shows it: one text without the continuation lines' statuses, URLs without their queries,
/// clipped.
fn shown(text: &str) -> String {
    let mut lines = text.split('\n').map(|line| line.trim_end_matches('\r'));
    let first = lines.next().unwrap_or_default().to_owned();
    let one = lines.fold(first, |mut out, line| {
        out.push(' ');
        out.push_str(REPLY_STATUS.find(line).map_or(line, |status| &line[status.end()..]));
        out
    });
    let bracketed = BRACKETED_QUERY.replace_all(&one, "<${1}${2}");
    clip(&collapse(&URL_QUERY.replace_all(&bracketed, "$1")))
}

/// `gmailError(error, password)` with its structured `McpErrorCode` set at classification time.
pub(crate) fn describe_failure(failure: &Failure, password: &str) -> McpFailure {
    let joined = [failure.response.as_deref(), failure.response_text.as_deref(), Some(failure.message.as_str())]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let redact = |text: &str| if password.is_empty() { text.to_owned() } else { text.replace(password, "[redacted]") };
    let detail = redact(&joined);
    let (code, mcp_code) = if UNAVAILABLE.is_match(&detail) || failure.response_code == Some(534) {
        ("UNAVAILABLE", McpErrorCode::GmailAppPasswordUnavailable)
    } else if matches!(failure.response_code, Some(400..=499)) {
        // A transient reply (`454 4.7.0`): the server could not check the password, which is not a refusal of it.
        ("FAILED", McpErrorCode::GmailAuthFailed)
    } else if failure.authentication_failed || failure.code == "EAUTH" || failure.response_code == Some(535) || REJECTED.is_match(&detail) {
        ("REJECTED", McpErrorCode::GmailPasswordRejected)
    } else if NETWORK_CODES.contains(&failure.code.as_str()) {
        ("NETWORK", McpErrorCode::GmailNetworkError)
    } else {
        ("FAILED", McpErrorCode::GmailAuthFailed)
    };
    // A refusal has several causes with different remedies that only the server's own words tell apart.
    let reply = || {
        let said = [failure.response.as_deref(), failure.response_text.as_deref()].into_iter().flatten().find(|part| !part.is_empty())?;
        Some(format!("Google replied: {}", shown(&redact(said))))
    };
    let suffix = match code {
        "FAILED" => shown(&detail),
        "REJECTED" | "UNAVAILABLE" => reply().unwrap_or_default(),
        _ => String::new(),
    };
    let message = if suffix.is_empty() {
        format!("GMAIL_APP_PASSWORD_{code}: {}", sentence(code))
    } else {
        format!("GMAIL_APP_PASSWORD_{code}: {} ({suffix})", sentence(code))
    };
    McpFailure::coded(mcp_code, message)
}

/// `gmailError(error, password)` rendered as the error's message.
#[cfg(test)]
pub(crate) fn describe(failure: &Failure, password: &str) -> String {
    describe_failure(failure, password).message
}

/// [`describe_failure`], also written to the daemon log.
pub(crate) fn report_failure(failure: &Failure, password: &str) -> McpFailure {
    let described = describe_failure(failure, password);
    crate::config::daemon_line(&format!("[gmail-app-password] {}", described.message));
    described
}

/// [`describe`], also written to the daemon log.
pub(crate) fn report(failure: &Failure, password: &str) -> String {
    report_failure(failure, password).message
}

/// `.replace(/\s+/g, ' ').trim()`.
fn collapse(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for c in text.chars() {
        if mixdog_js::is_js_space(c) {
            in_space = true;
        } else {
            if in_space {
                out.push(' ');
            }
            in_space = false;
            out.push(c);
        }
    }
    // A leading run of spaces leaves one in front; `trim` takes it.
    mixdog_js::js_trim(&out).to_owned()
}

/// `clip(value, 200)`: the first 200 UTF-16 units and an ellipsis.
fn clip(text: &str) -> String {
    if mixdog_js::utf16_len(text) > DETAIL_CHARS { format!("{}…", mixdog_js::slice_utf16(text, DETAIL_CHARS)) } else { text.to_owned() }
}

/// The Gmail app-password check.
pub struct GmailAppPassword {
    imap: Target,
    smtp: Target,
    tls: Arc<ClientConfig>,
    timeouts: Timeouts,
    hello: String,
}

fn client_config(roots: RootCertStore) -> Arc<ClientConfig> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("the ring provider supports the default protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(config)
}

impl GmailAppPassword {
    /// Talks to Gmail, trusting the bundled roots and the system's.
    pub fn new() -> Self {
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        for certificate in rustls_native_certs::load_native_certs().certs {
            // A system certificate this library cannot parse is skipped, as Node skips none
            // of its own: the rest still verify.
            let _ = roots.add(certificate);
        }
        Self::with_servers(Target::new("imap.gmail.com", 993), Target::new("smtp.gmail.com", 465), roots, Timeouts::default())
    }

    /// The same check against other servers.
    pub fn with_servers(imap: Target, smtp: Target, roots: RootCertStore, timeouts: Timeouts) -> Self {
        Self { imap, smtp, tls: client_config(roots), timeouts, hello: smtp::default_hello_name() }
    }

    /// Replaces the name sent with EHLO.
    pub fn with_hello_name(mut self, name: &str) -> Self {
        self.hello = name.to_owned();
        self
    }

    /// The IMAP server of the account's mailbox.
    pub(crate) fn imap_leg(&self) -> Leg<'_> {
        Leg { target: &self.imap, tls: &self.tls, timeouts: self.timeouts }
    }

    /// The SMTP server mail is sent through.
    pub(crate) fn smtp_leg(&self) -> Leg<'_> {
        Leg { target: &self.smtp, tls: &self.tls, timeouts: self.timeouts }
    }

    /// The name sent with EHLO.
    pub(crate) fn hello_name(&self) -> &str {
        &self.hello
    }

    /// `verifyGmailAppPassword` returning a coded [`McpFailure`].
    pub async fn check_failure(&self, email: &str, password: &str) -> Result<(), McpFailure> {
        let imap = Leg { target: &self.imap, tls: &self.tls, timeouts: self.timeouts };
        let smtp = Leg { target: &self.smtp, tls: &self.tls, timeouts: self.timeouts };
        let outcome = match imap::verify(&imap, email, password).await {
            Ok(()) => smtp::verify(&smtp, &self.hello, email, password).await,
            Err(failure) => Err(failure),
        };
        outcome.map_err(|failure| report_failure(&failure, password))
    }

    /// `verifyGmailAppPassword`: IMAP, then SMTP; the first failure ends it.
    pub async fn check(&self, email: &str, password: &str) -> Result<(), String> {
        self.check_failure(email, password).await.map_err(|failure| failure.message)
    }
}

impl Default for GmailAppPassword {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl GmailVerifier for GmailAppPassword {
    async fn verify(&self, email: &str, password: &str) -> Result<(), McpFailure> {
        self.check_failure(email, password).await
    }
}
