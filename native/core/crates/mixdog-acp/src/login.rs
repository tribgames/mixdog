//! Signing in to an agent: the CLI's own interactive login, run for the user. The page it prints
//! is the flow's state for the client to open, a code that page shows is written to the CLI, and
//! the CLI stores the credential itself: Mixdog reads the page's address and the exit, nothing else.
//! A registry agent is asked the protocol's `authenticate` in a process of its own with a staging
//! home: it writes the page on its stderr, the address a browser elsewhere ended on is delivered to
//! its loopback listener, and the sign-in it stores there is moved into the agent's home once it
//! succeeded.
//!
//! A sign-in is a [`LoginSession`] kept by the account service's flow registry, so it is started,
//! read, completed and cancelled by the `account/*OAuthProviderLogin` calls every provider
//! sign-in uses, and published on `login:<flowId>`. The registry's own expiry ends one the user
//! walked away from.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use async_trait::async_trait;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::call::Reply;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::common::EventSource;
use mixdog_core_api::domain::login::LoginError;
use mixdog_core_api::domain::login::LoginFailure;
use mixdog_core_api::domain::login::LoginInput;
use mixdog_core_api::domain::login::LoginSession;
use mixdog_core_api::domain::login::LoginState;
use mixdog_core_api::domain::process::ExitStatus;
use mixdog_core_api::domain::process::OutputStream;
use mixdog_core_api::domain::process::ProcessEvent;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::error::CoreError;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::service::Admit;
use mixdog_core_api::service::DomainService;
use mixdog_core_base::support::OpScopes;
use mixdog_core_domains::domains::ai_account::failure::Failure;
use mixdog_core_domains::domains::ai_account::flows::OAuthFlows;
use mixdog_core_domains::domains::ai_account::flows::Settle;
use mixdog_protocol::ProcessHandle;
use mixdog_rt::TaskClass;
use serde_json::Value;
use serde_json::json;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::agents::AccountEvent;
use crate::agents::Agents;
use crate::agents::Readiness;
use crate::agents::lock;
use crate::connection::Connection;
use crate::connection::Fault;
use crate::connection::Launch;
use crate::connection::Temp;
use crate::connection::remove_folder;
use crate::connection::spawn_piped;
use crate::preset::AgentPreset;
use crate::preset::Distribution;
use crate::preset::Login;
use crate::session::Program;
use crate::session::initialize;
use crate::session::launch;

const DOMAIN: &str = "account";
const BEGIN: &str = "account/beginOAuthProviderLogin";
const FORGET: &str = "account/forgetProviderAuth";

/// The helper subcommand Python's `webbrowser` invokes as `BROWSER` during ACP runs.
pub const BROWSER_HELPER_SUBCOMMAND: &str = "acp-browser";
/// The stderr line marker emitted by the `acp-browser` helper before the sign-in URL.
pub const BROWSER_URL_MARKER: &str = "MIXDOG_ACP_AUTH_URL=";
/// Python's `os.pathsep`, which `webbrowser.register_standard_browsers()` splits `BROWSER` on before `shlex.split`.
pub const PYTHON_PATH_SEP: char = if cfg!(windows) { ';' } else { ':' };

/// Writes the URL Python's `webbrowser` passed to this helper as one marked line on `writer`.
pub fn write_browser_url(url: Option<&str>, mut writer: impl std::io::Write) {
    let Some(raw) = url else { return };
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return;
    }
    let _ = writeln!(writer, "{BROWSER_URL_MARKER}{cleaned}");
    let _ = writer.flush();
}

/// Entry point for the `acp-browser` helper subcommand: writes the received URL to stderr behind
/// [`BROWSER_URL_MARKER`] and exits 0.
pub fn run_browser_helper(args: &[std::ffi::OsString]) -> i32 {
    let url = args.first().map(|arg| arg.to_string_lossy());
    write_browser_url(url.as_deref(), std::io::stderr().lock());
    0
}

/// Why the `BROWSER` helper path could not be expressed for Python's `webbrowser` and fell back to a no-op executable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserFallbackReason {
    CurrentExeFailed,
    NonUtf8Path,
    EmptyPath,
    PathSeparator,
    ControlChar,
}

impl BrowserFallbackReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CurrentExeFailed => "current_exe_failed",
            Self::NonUtf8Path => "non_utf8_path",
            Self::EmptyPath => "empty_path",
            Self::PathSeparator => "path_separator",
            Self::ControlChar => "control_char",
        }
    }
}

/// The `BROWSER` environment value given to the official ACP server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserEnv {
    pub value: String,
    pub uses_helper: bool,
    pub fallback_reason: Option<BrowserFallbackReason>,
}

/// Quotes one argument for Python's POSIX `shlex.split(entry, posix=True)`, keeping backslashes, spaces,
/// double quotes, `$` and `%` verbatim while escaping embedded `'`.
fn shlex_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', r"'\''"))
}

/// Formats `BROWSER` for Python's `webbrowser` (`os.environ["BROWSER"].split(os.pathsep)` then
/// `shlex.split(entry, posix=True)`) so it invokes `exe` with [`BROWSER_HELPER_SUBCOMMAND`] and `%s`.
/// Returns `Err` when `exe` cannot be represented without breaking `os.pathsep` splitting or `shlex`.
pub fn browser_env_for(exe: &std::path::Path, path_sep: char) -> Result<String, BrowserFallbackReason> {
    let Some(raw) = exe.to_str() else {
        return Err(BrowserFallbackReason::NonUtf8Path);
    };
    if raw.is_empty() {
        return Err(BrowserFallbackReason::EmptyPath);
    }
    if raw.contains(path_sep) {
        return Err(BrowserFallbackReason::PathSeparator);
    }
    if raw.chars().any(|c| matches!(c, '\0' | '\r' | '\n')) {
        return Err(BrowserFallbackReason::ControlChar);
    }
    Ok(format!("{} {BROWSER_HELPER_SUBCOMMAND} %s", shlex_quote(raw)))
}

/// A non-shell `BROWSER` value that opens nothing, writes nothing to stdout/stderr, and exits 0 immediately so
/// Python's `webbrowser` never falls through to the OS default browser or Linux console browsers (`lynx`/`w3m`).
pub fn fallback_browser_env_for(is_windows: bool, system_root: Option<&str>) -> String {
    if !is_windows {
        return "/usr/bin/true %s:/bin/true %s:true %s".to_owned();
    }
    let mut entries = Vec::new();
    if let Some(root) = system_root
        .map(|root| root.trim_end_matches(['\\', '/']))
        .filter(|root| !root.is_empty() && !root.contains(';') && !root.chars().any(|c| matches!(c, '\0' | '\r' | '\n')))
    {
        entries.push(format!("{} %s", shlex_quote(&format!(r"{root}\System32\systray.exe"))));
        entries.push(format!("{} /EXENAME=%s", shlex_quote(&format!(r"{root}\System32\doskey.exe"))));
    }
    entries.push("systray.exe %s".to_owned());
    entries.push("doskey.exe /EXENAME=%s".to_owned());
    entries.join(";")
}

/// Builds the `BROWSER` value pointing at `exe` when expressible, otherwise falling back to a non-shell no-op
/// executable so the agent still never opens a system or console browser.
pub fn browser_env_or_fallback(
    exe: Result<&std::path::Path, BrowserFallbackReason>,
    path_sep: char,
    is_windows: bool,
    system_root: Option<&str>,
) -> BrowserEnv {
    match exe.and_then(|path| browser_env_for(path, path_sep)) {
        Ok(value) => BrowserEnv { value, uses_helper: true, fallback_reason: None },
        Err(reason) => BrowserEnv { value: fallback_browser_env_for(is_windows, system_root), uses_helper: false, fallback_reason: Some(reason) },
    }
}

/// Builds the `BROWSER` value for this process: Mixdog's own [`BROWSER_HELPER_SUBCOMMAND`] when expressible,
/// otherwise a non-shell no-op fallback.
pub fn current_browser_env() -> BrowserEnv {
    let exe = std::env::current_exe().map_err(|_| BrowserFallbackReason::CurrentExeFailed);
    let system_root = if cfg!(windows) {
        std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("WINDIR"))
            .and_then(|value| value.into_string().ok())
            .or_else(|| Some(r"C:\Windows".to_owned()))
    } else {
        None
    };
    browser_env_or_fallback(exe.as_deref().map_err(|&reason| reason), PYTHON_PATH_SEP, cfg!(windows), system_root.as_deref())
}

/// Whether a `BROWSER` environment value invokes Mixdog's own [`BROWSER_HELPER_SUBCOMMAND`].
pub fn uses_browser_helper(browser_value: &str) -> bool {
    browser_value.ends_with(&format!(" {BROWSER_HELPER_SUBCOMMAND} %s"))
}

/// The first web address in a line the CLI wrote, without the terminal's colour codes around it.
pub fn page_in(line: &str) -> Option<String> {
    let at = line.find("https://")?;
    let page: String = line[at..].chars().take_while(|c| !c.is_whitespace() && !c.is_control()).collect();
    (page.len() > "https://".len()).then_some(page)
}

/// Whether `candidate` is Google's HTTPS OAuth authorization endpoint (`/o/oauth2/v2/auth` or `/o/oauth2/auth`).
pub fn is_google_accounts_url(candidate: &str) -> bool {
    let Ok(parsed) = url::Url::parse(candidate) else {
        return false;
    };
    parsed.scheme() == "https"
        && parsed.host_str() == Some("accounts.google.com")
        && parsed.port().is_none()
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && matches!(parsed.path(), "/o/oauth2/v2/auth" | "/o/oauth2/auth")
}

/// Strips ANSI CSI escape sequences from `text`.
fn strip_ansi_csi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if chars.peek() == Some(&'[') {
                let _ = chars.next();
                for next in chars.by_ref() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

/// Parses `text` (after optional ANSI colour codes and surrounding whitespace) only if the whole text is a single
/// Google OAuth authorization URL.
fn standalone_oauth_url(text: &str) -> Option<String> {
    let cleaned = strip_ansi_csi(text);
    let candidate = cleaned.trim();
    if candidate.is_empty() || !candidate.starts_with("https://") || candidate.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    is_google_accounts_url(candidate).then(|| candidate.to_owned())
}

/// Which stderr source supplied the sign-in URL for an `AcpAuthenticate` flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthUrlSource {
    BrowserHelper,
    LinkLine,
}

impl AuthUrlSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BrowserHelper => "browser-helper",
            Self::LinkLine => "link-line",
        }
    }
}

/// Scans an ACP agent's stderr lines for Google OAuth authorization URLs from either a line starting with
/// [`BROWSER_URL_MARKER`] or the preset's `link_line` prompt (same line or immediately following line).
/// Suppresses consecutive duplicate URLs (e.g. helper marker and link line carrying the same URL) while
/// emitting a newer URL when it differs from the one already shown.
#[derive(Clone, Debug)]
pub struct AuthPageScanner {
    link_line: String,
    expect_link_on_next_line: bool,
    last_url: Option<String>,
}

impl AuthPageScanner {
    pub fn new(link_line: String) -> Self {
        Self { link_line, expect_link_on_next_line: false, last_url: None }
    }

    fn accept(&mut self, page: String, source: AuthUrlSource) -> Option<(String, AuthUrlSource)> {
        if self.last_url.as_deref() == Some(page.as_str()) {
            return None;
        }
        self.last_url = Some(page.clone());
        Some((page, source))
    }

    pub fn feed(&mut self, line: &str) -> Option<(String, AuthUrlSource)> {
        let was_expecting = std::mem::take(&mut self.expect_link_on_next_line);
        let raw = line.trim_end_matches(['\r', '\n']);
        if let Some(rest) = raw.strip_prefix(BROWSER_URL_MARKER) {
            let candidate = rest.trim_end();
            if !candidate.is_empty() && !candidate.chars().any(|c| c.is_whitespace() || c.is_control()) && is_google_accounts_url(candidate) {
                return self.accept(candidate.to_owned(), AuthUrlSource::BrowserHelper);
            }
            return None;
        }
        let trimmed = raw.trim();
        if !self.link_line.is_empty()
            && let Some(rest) = trimmed.strip_prefix(self.link_line.as_str())
        {
            let rest = rest.trim();
            if rest.is_empty() {
                self.expect_link_on_next_line = true;
            } else if let Some(page) = standalone_oauth_url(rest) {
                return self.accept(page, AuthUrlSource::LinkLine);
            }
            return None;
        }
        if was_expecting && let Some(page) = standalone_oauth_url(trimmed) {
            return self.accept(page, AuthUrlSource::LinkLine);
        }
        None
    }
}

/// Fixed failure categories written to `daemon.log` (never free-form agent stderr or error text).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginFailureCategory {
    StartFailed,
    Disabled,
    ProgramNotFound,
    InitializeFailed,
    InitializeRpcError,
    InitializeProcessExited,
    MethodUnsupported,
    AuthenticateFailed,
    AuthenticateRpcError,
    AuthenticateProcessExited,
    AdoptFailed,
}

impl LoginFailureCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StartFailed => "start_failed",
            Self::Disabled => "disabled",
            Self::ProgramNotFound => "program_not_found",
            Self::InitializeFailed => "initialize_failed",
            Self::InitializeRpcError => "initialize_rpc_error",
            Self::InitializeProcessExited => "initialize_process_exited",
            Self::MethodUnsupported => "method_unsupported",
            Self::AuthenticateFailed => "authenticate_failed",
            Self::AuthenticateRpcError => "authenticate_rpc_error",
            Self::AuthenticateProcessExited => "authenticate_process_exited",
            Self::AdoptFailed => "adopt_failed",
        }
    }

    fn from_start_fault(fault: &Fault) -> Self {
        match fault {
            Fault::NotFound => Self::ProgramNotFound,
            Fault::Start(_) | Fault::Closed(_) | Fault::Input(_) | Fault::Rpc(_) => Self::StartFailed,
        }
    }

    fn from_initialize_fault(fault: &Fault) -> Self {
        match fault {
            Fault::NotFound => Self::ProgramNotFound,
            Fault::Closed(_) => Self::InitializeProcessExited,
            Fault::Rpc(_) => Self::InitializeRpcError,
            Fault::Start(_) | Fault::Input(_) => Self::InitializeFailed,
        }
    }

    fn from_authenticate_fault(fault: &Fault) -> Self {
        match fault {
            Fault::NotFound => Self::ProgramNotFound,
            Fault::Closed(_) => Self::AuthenticateProcessExited,
            Fault::Rpc(_) => Self::AuthenticateRpcError,
            Fault::Start(_) | Fault::Input(_) => Self::AuthenticateFailed,
        }
    }
}

fn single_line_field(value: &str) -> String {
    value.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn format_login_started(preset_id: &str, program: &str, version: &str, browser_helper: bool) -> String {
    let browser = if browser_helper { "helper" } else { "fallback-link-line" };
    format!("[acp.login] preset={preset_id} stage=started program={} version={} browser={browser}", single_line_field(program), single_line_field(version),)
}

pub fn format_login_initialize_answered(preset_id: &str) -> String {
    format!("[acp.login] preset={preset_id} stage=initialize_answered")
}

pub fn format_login_authenticate_asked(preset_id: &str, method_id: &str) -> String {
    format!("[acp.login] preset={preset_id} stage=authenticate_asked method={}", single_line_field(method_id))
}

pub fn format_login_page_shown(preset_id: &str, source: AuthUrlSource) -> String {
    format!("[acp.login] preset={preset_id} stage=page_shown source={}", source.as_str())
}

pub fn format_login_answered(preset_id: &str) -> String {
    format!("[acp.login] preset={preset_id} stage=answered")
}

pub fn format_login_failed(preset_id: &str, category: LoginFailureCategory) -> String {
    format!("[acp.login] preset={preset_id} stage=failed category={}", category.as_str())
}

pub fn format_login_cancelled(preset_id: &str) -> String {
    format!("[acp.login] preset={preset_id} stage=cancelled")
}

struct Shared {
    state: watch::Sender<LoginState>,
    /// The cursor over `state`, taken out for the wait of the one `next` that runs.
    cursor: Mutex<Option<watch::Receiver<LoginState>>>,
    next_turn: mixdog_rt::Gate,
    /// Fires once the terminal state was delivered: queued `next` callers end with `None`.
    ended: CancellationToken,
    delivered_terminal: AtomicBool,
    processes: Arc<dyn ProcessManager>,
    handle: ProcessHandle,
    /// Fired by a cancel and by the feature being turned off.
    stop: CancellationToken,
    /// Where what the user pastes goes.
    answer: Answer,
}

/// Where what the user pastes goes.
enum Answer {
    /// The code the page showed, as a line of the CLI's stdin.
    Stdin,
    /// The address the page sent the browser to, to the agent's loopback listener, known once the page is: `None` for a
    /// page that sends the browser anywhere else.
    Loopback(Mutex<Option<Loopback>>),
}

/// The agent's loopback listener a sign-in page sends the browser back to: its `redirect_uri`, an HTTP address on
/// `127.0.0.1`, and the `state` the listener checks.
#[derive(Clone)]
struct Loopback {
    redirect: url::Url,
    state: String,
}

impl Loopback {
    /// The listener the sign-in page `page` sends the browser back to; `None` for a page that sends it anywhere else.
    fn of(page: &str) -> Option<Self> {
        let page = url::Url::parse(page).ok()?;
        let named = |key: &str| page.query_pairs().find(|(name, _)| name == key).map(|(_, value)| value.into_owned());
        let redirect = url::Url::parse(&named("redirect_uri")?).ok()?;
        let loopback = redirect.scheme() == "http"
            && redirect.host_str() == Some("127.0.0.1")
            && redirect.port().is_some()
            && redirect.username().is_empty()
            && redirect.password().is_none();
        loopback.then(|| Self { redirect, state: named("state").unwrap_or_default() })
    }

    /// The address the browser would have reached the listener with, from what the user pasted: the address the page
    /// ended on, its query, or the code alone. Only the code or the error is taken from it; the listener's address and the
    /// state are the page's own. `Err` says why a paste is none of this sign-in's.
    fn target(&self, pasted: &str) -> Result<url::Url, String> {
        let pasted = pasted.trim();
        let query = match pasted.split_once('?') {
            Some((_, query)) => query.split('#').next().unwrap_or_default(),
            None if pasted.contains('=') => pasted,
            None if pasted.contains("://") => return Err("The address holds no sign-in code. Paste the whole address the sign-in page ended on.".into()),
            None => "",
        };
        let pairs: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes()).into_owned().collect();
        let named = |key: &str| pairs.iter().find(|(name, _)| name == key).map(|(_, value)| value.clone()).filter(|value| !value.is_empty());
        if named("state").is_some_and(|state| state != self.state) {
            return Err("The address is of another sign-in. Paste the address this sign-in's page ended on.".into());
        }
        let (code, error) = if query.is_empty() { (Some(pasted.to_owned()), None) } else { (named("code"), named("error")) };
        if code.is_none() && error.is_none() {
            return Err("The address holds no sign-in code. Paste the whole address the sign-in page ended on.".into());
        }
        let mut target = self.redirect.clone();
        {
            let mut query = target.query_pairs_mut();
            query.append_pair("state", &self.state);
            for (key, value) in [("code", code), ("error", error)] {
                if let Some(value) = value {
                    query.append_pair(key, &value);
                }
            }
        }
        Ok(target)
    }
}

/// Asks the agent's loopback listener for `target` as the browser that signed in would have; the status its answer
/// starts with is all that is read of it.
async fn deliver(target: &url::Url) -> Result<(), String> {
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;
    let gone = || "The sign-in no longer waits for its page. Start the sign-in again.".to_owned();
    let port = target.port().ok_or_else(gone)?;
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.map_err(|_| gone())?;
    let request = format!("GET {} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n", &target[url::Position::BeforePath..]);
    stream.write_all(request.as_bytes()).await.map_err(|_| gone())?;
    let (mut answer, mut chunk) = (Vec::new(), [0_u8; 256]);
    while !answer.windows(2).any(|end| end == b"\r\n") {
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => answer.extend_from_slice(&chunk[..read]),
        }
    }
    let status = String::from_utf8_lossy(&answer).split_whitespace().nth(1).and_then(|status| status.parse::<u16>().ok());
    match status {
        Some(200..=299) => Ok(()),
        Some(status) => Err(format!("The sign-in did not take the address (HTTP {status}). Start the sign-in again.")),
        None => Err(gone()),
    }
}

impl Shared {
    /// Moves to `next` unless the sign-in already ended.
    fn advance(&self, next: LoginState) {
        self.state.send_if_modified(|current| {
            if current.is_terminal() {
                return false;
            }
            *current = next;
            true
        });
    }

    fn failed(&self, message: String) {
        self.advance(LoginState::Failed(LoginFailure::Failed { code: "agentLogin".into(), message }));
    }
}

/// Follows the CLI to its exit: the page it prints, then how it ended.
async fn follow(shared: Arc<Shared>, mut events: Box<dyn EventSource<ProcessEvent>>) {
    // Each stream's unfinished line: the prompt the CLI leaves open on one is no part of what it writes on the other.
    let (mut out, mut err): (Vec<u8>, Vec<u8>) = Default::default();
    // The last whole line of the CLI's stderr: why it gave up, when it did.
    let mut said = String::new();
    let exit = loop {
        let event = tokio::select! {
            biased;
            () = shared.stop.cancelled() => break None,
            event = events.next() => event,
        };
        match event {
            Some(ProcessEvent::Output { stream, bytes, .. }) => {
                let reason = stream == OutputStream::Stderr;
                let line = if reason { &mut err } else { &mut out };
                for byte in bytes {
                    if byte != b'\n' {
                        line.push(byte);
                        continue;
                    }
                    let text = String::from_utf8_lossy(&std::mem::take(line)).trim().to_owned();
                    if let Some(page) = page_in(&text) {
                        // The page takes the user to a code where the CLI has no callback of its own to receive it.
                        shared.advance(LoginState::Authorize { url: page.clone(), manual_url: Some(page) });
                    } else if reason && !text.is_empty() {
                        said = text;
                    }
                }
            }
            Some(ProcessEvent::Exited { exit, .. }) => break Some(exit),
            // A source that ended without the exit tells nothing of the process.
            None => break None,
        }
    };
    match exit {
        Some(exit) if exit.status == ExitStatus::Code(0) => shared.advance(LoginState::Done { account: None }),
        Some(_) if said.is_empty() => shared.failed("The sign-in ended without signing in.".into()),
        Some(_) => shared.failed(said),
        None => {
            let _ = shared.processes.kill(&shared.handle);
            if shared.stop.is_cancelled() {
                shared.advance(LoginState::Cancelled);
            } else {
                shared.failed("The sign-in's process was lost.".into());
            }
        }
    }
}

/// A sign-in through the protocol's `authenticate`, asked of a process of the agent's own in the staging home `staging`.
struct Authenticate {
    agents: Arc<Agents>,
    preset: AgentPreset,
    method_id: String,
    /// What starts the agent's stderr line that names the sign-in page.
    link_line: String,
    program: String,
    version: String,
    staging: AbsPath,
    /// Holds the build the sign-in's process runs from against an update until the sign-in is over.
    _held: crate::upkeep::Starting,
}

impl Authenticate {
    /// Asks the agent to sign in, shows the page it names, and keeps the sign-in once it answers; a cancelled or failed
    /// sign-in leaves the agent's home and its server as they were. The staging home goes either way.
    async fn run(self, shared: Arc<Shared>, connection: Arc<Connection>) {
        let browser_helper = self.preset.env.iter().any(|(key, value)| key == "BROWSER" && uses_browser_helper(value));
        mixdog_rt::node_stderr!("{}", format_login_started(&self.preset.id, &self.program, &self.version, browser_helper));
        let mut lines = connection.stderr_lines();
        let preset_id = self.preset.id.as_str();
        let asked = async {
            let capabilities = initialize(&connection).await.map_err(|fault| (LoginFailureCategory::from_initialize_fault(&fault), fault.to_string()))?;
            mixdog_rt::node_stderr!("{}", format_login_initialize_answered(preset_id));
            let mut methods = capabilities.get("authMethods").and_then(Value::as_array).into_iter().flatten();
            if !methods.any(|method| method.get("id").and_then(Value::as_str) == Some(self.method_id.as_str())) {
                return Err((LoginFailureCategory::MethodUnsupported, format!("{} offers no {} sign-in.", self.preset.label, self.method_id)));
            }
            mixdog_rt::node_stderr!("{}", format_login_authenticate_asked(preset_id, &self.method_id));
            connection
                .request("authenticate", json!({ "methodId": self.method_id }))
                .await
                .map_err(|fault| (LoginFailureCategory::from_authenticate_fault(&fault), fault.to_string()))?;
            Ok(capabilities)
        };
        // The window that asked opens the page. Where it sends the browser back to the agent's loopback listener, a browser
        // on another machine cannot reach it: the address that browser ended on is pasted and delivered here.
        let mut scanner = AuthPageScanner::new(self.link_line.clone());
        let outcome = {
            let shown = async {
                while let Some(line) = lines.recv().await {
                    if let Some((page, source)) = scanner.feed(&line) {
                        mixdog_rt::node_stderr!("{}", format_login_page_shown(preset_id, source));
                        let loopback = Loopback::of(&page);
                        let manual_url = loopback.is_some().then(|| page.clone());
                        if let Answer::Loopback(at) = &shared.answer {
                            *lock(at) = loopback;
                        }
                        shared.advance(LoginState::Authorize { url: page, manual_url });
                    }
                }
                std::future::pending::<()>().await
            };
            tokio::select! {
                biased;
                () = shared.stop.cancelled() => None,
                () = shown => None,
                asked = asked => Some(asked),
            }
        };
        // Done once the sign-in is the agent's: what its server, signed in already, tells of the account in a session it
        // opens in the staging home follows, and the sign-in's settle waits for it, so that its look finds the models the
        // agent runs. No other server is started for it. Ending the sign-in's process (which may take its whole grace) and
        // clearing its staging home and temporary folder come after.
        let told = match outcome {
            Some(Ok(capabilities)) => {
                mixdog_rt::node_stderr!("{}", format_login_answered(preset_id));
                match self.agents.adopt_sign_in(&self.preset, &self.staging).await {
                    Ok(sign_in) => {
                        shared.advance(LoginState::Done { account: None });
                        Some((sign_in, capabilities))
                    }
                    Err(message) => {
                        mixdog_rt::node_stderr!("{}", format_login_failed(preset_id, LoginFailureCategory::AdoptFailed));
                        shared.failed(message);
                        None
                    }
                }
            }
            Some(Err((category, message))) => {
                mixdog_rt::node_stderr!("{}", format_login_failed(preset_id, category));
                shared.failed(message);
                None
            }
            None => {
                mixdog_rt::node_stderr!("{}", format_login_cancelled(preset_id));
                shared.advance(LoginState::Cancelled);
                None
            }
        };
        if let Some(((sign_in, epoch), capabilities)) = &told {
            let probed = self.agents.told_by_sign_in(&self.preset, &connection, capabilities).await;
            self.agents.sign_in_told(&self.preset, *sign_in, *epoch, probed).await;
        }
        if told.is_some() {
            connection.close_gracefully(crate::shared::grace(0)).await;
        } else {
            connection.kill();
            connection.exited().cancelled().await;
        }
        remove_folder(self.agents.parts.files.as_ref(), self.staging, "the sign-in's staging home").await;
    }
}

struct AgentLogin(Arc<Shared>);

#[async_trait]
impl LoginSession for AgentLogin {
    fn state(&self) -> LoginState {
        self.0.state.borrow().clone()
    }

    async fn next(&self) -> Option<LoginState> {
        if self.0.delivered_terminal.load(Ordering::Acquire) {
            return None;
        }
        let state = self
            .0
            .next_turn
            .run(&self.0.ended, async {
                let mut cursor = lock(&self.0.cursor).take()?;
                let changed = cursor.changed().await;
                let state = changed.ok().map(|()| cursor.borrow_and_update().clone());
                *lock(&self.0.cursor) = Some(cursor);
                state
            })
            .await
            .ok()??;
        if state.is_terminal() {
            self.0.delivered_terminal.store(true, Ordering::Release);
            self.0.ended.cancel();
        }
        Some(state)
    }

    /// The code the sign-in page showed, which the CLI reads as a line; or the address the page ended on, delivered to
    /// the agent's loopback listener.
    async fn provide(&self, input: LoginInput) -> Result<(), LoginError> {
        let LoginInput::AuthorizationCode(code) = input;
        match &*self.0.state.borrow() {
            state if state.is_terminal() => return Err(LoginError::Finished),
            LoginState::Authorize { .. } | LoginState::Waiting => {}
            _ => return Err(LoginError::InputNotExpected),
        }
        let Answer::Loopback(at) = &self.0.answer else {
            let mut line = code.trim().as_bytes().to_vec();
            line.push(b'\n');
            return match self.0.processes.write_stdin_whole(&self.0.handle, line).await {
                Ok(()) => {
                    self.0.advance(LoginState::Waiting);
                    Ok(())
                }
                Err(_) => Err(LoginError::Finished),
            };
        };
        let Some(loopback) = lock(at).clone() else { return Err(LoginError::InputNotExpected) };
        let refused = |message: String| LoginError::Failed(LoginFailure::Failed { code: "agentLogin".into(), message });
        let target = loopback.target(&code).map_err(refused)?;
        let delivered = tokio::select! {
            biased;
            () = self.0.stop.cancelled() => return Err(LoginError::Finished),
            delivered = deliver(&target) => delivered,
        };
        delivered.map_err(refused)?;
        self.0.advance(LoginState::Waiting);
        Ok(())
    }

    fn cancel(&self) {
        self.0.stop.cancel();
        self.0.advance(LoginState::Cancelled);
        let _ = self.0.processes.kill(&self.0.handle);
    }
}

impl Agents {
    /// Starts `preset`'s own login. A sign-in of the preset that still runs is ended first. The account stays the one
    /// signed in, with what was read of its quota, until the sign-in settles.
    pub async fn begin_login(self: &Arc<Self>, preset: &AgentPreset) -> Result<Box<dyn LoginSession>, String> {
        if !self.enabled() {
            return Err("ACP agents are turned off in Settings.".to_owned());
        }
        let login = preset.login.as_ref().ok_or_else(|| format!("{} has no sign-in to start from the app.", preset.label))?;
        // A later step of the agent signs in only once the steps before it are done.
        if let Some(why) = self.earlier_step_outstanding(&lock(&self.slots), preset) {
            return Err(why);
        }
        let cwd = AbsPath::new(self.parts.probe_cwd.clone()).ok_or_else(|| "The sign-in has no folder to start in.".to_owned())?;
        let stop = CancellationToken::new();
        if let Some(prior) = lock(&self.logins).insert(preset.id.clone(), stop.clone()) {
            prior.cancel();
        }
        let shared = |handle: ProcessHandle, answer: Answer| {
            let (state, cursor) = watch::channel(LoginState::Starting);
            Arc::new(Shared {
                state,
                cursor: Mutex::new(Some(cursor)),
                next_turn: mixdog_rt::Gate::default(),
                ended: CancellationToken::new(),
                delivered_terminal: AtomicBool::new(false),
                processes: self.parts.processes.clone(),
                handle,
                stop: stop.clone(),
                answer,
            })
        };
        match login {
            Login::Cli { args, env_remove, .. } => {
                // A CLI not looked at yet is found first: it may be only where its installer put it.
                if lock(&self.slots).get(&preset.id).is_none_or(|slot| slot.program.is_none()) {
                    self.look(preset).await;
                }
                // Turned off while the sign-in waited: nothing of the agents starts.
                if !self.enabled() {
                    return Err("ACP agents were turned off before the sign-in started.".to_owned());
                }
                let launch = Launch {
                    program: self.program(preset).path,
                    args: args.clone(),
                    env: preset.env.clone(),
                    env_remove: env_remove.clone(),
                    cwd,
                    no_child_processes: false,
                };
                let (handle, events) =
                    spawn_piped(&self.parts.processes, launch).await.map_err(|fault| format!("{}'s sign-in did not start: {fault}", preset.label))?;
                let shared = shared(handle, Answer::Stdin);
                drop(mixdog_rt::spawn("acp.login", TaskClass::Work, follow(shared.clone(), events)));
                Ok(Box::new(AgentLogin(shared)))
            }
            Login::AcpAuthenticate { method_id, link_line, .. } => {
                let held = self.hold_program(preset);
                let (connection, staging, program, version) = self.start_authenticate(preset, cwd).await?;
                let shared = shared(connection.handle().clone(), Answer::Loopback(Mutex::new(None)));
                let asked = Authenticate {
                    agents: self.clone(),
                    preset: preset.clone(),
                    method_id: method_id.clone(),
                    link_line: link_line.clone(),
                    program,
                    version,
                    staging,
                    _held: held,
                };
                drop(mixdog_rt::spawn("acp.login", TaskClass::Work, asked.run(shared.clone(), connection)));
                Ok(Box::new(AgentLogin(shared)))
            }
        }
    }

    /// Starts `preset`'s installed build for a sign-in, in a temporary folder of its own and with a home of its own, a new
    /// staging folder `<acp data>/homes/<preset id>.login-<n>` beside the agent's home: the sign-in the agent already
    /// holds, and the server that runs on it, stay as they are until this one succeeds.
    async fn start_authenticate(self: &Arc<Self>, preset: &AgentPreset, cwd: AbsPath) -> Result<(Arc<Connection>, AbsPath, String, String), String> {
        let Distribution::Registry { home_env, .. } = &preset.distribution else { return Err(format!("{} signs in with its CLI.", preset.label)) };
        let installed = self.installed(preset).await?.ok_or_else(|| format!("{} is not installed. Install it in Settings.", preset.label))?;
        let program_path = installed.program.path.clone();
        let version = installed.version.clone();
        let home = self.home(preset);
        let staging = home.with_file_name(format!("{}{}{}", preset.id, crate::registry::LOGIN_HOME, uuid::Uuid::new_v4().simple()));
        let staging = AbsPath::new(&staging).ok_or_else(|| format!("{} is not an absolute folder", staging.display()))?;
        let files = self.parts.files.clone();
        files.make_folder(staging.clone()).await?;
        let not_started = |fault: Fault| (LoginFailureCategory::from_start_fault(&fault), format!("{}'s sign-in did not start: {fault}", preset.label));
        let started = async {
            let program = Program { env: vec![(home_env.clone(), staging.as_path().to_string_lossy().into_owned())], ..installed.program };
            let temp = Temp { folder: self.server_temp().await.map_err(not_started)?, files: files.clone() };
            // Turned off while the sign-in waited: nothing of the agents starts.
            if !self.enabled() {
                remove_folder(files.as_ref(), temp.folder, "the sign-in's temporary folder").await;
                return Err((LoginFailureCategory::Disabled, "ACP agents were turned off before the sign-in started.".to_owned()));
            }
            let (connection, _incoming) =
                Connection::start_in(self.parts.processes.clone(), launch(preset, &program, cwd), Some(temp)).await.map_err(not_started)?;
            Ok(connection)
        }
        .await;
        match started {
            Ok(connection) => Ok((connection, staging, program_path, version)),
            Err((category, message)) => {
                mixdog_rt::node_stderr!("{}", format_login_failed(&preset.id, category));
                let _ = files.remove_folder(staging).await;
                Err(message)
            }
        }
    }

    /// The sign-in a staging home `staging` holds is `preset`'s from here: its files are written into the agent's home,
    /// each whole and the credential last, and stay in the staging home for the sign-in's server, which goes on running
    /// on them. What the agent told of the account before stands no longer, and the server that runs on the account it
    /// held before is taken out of use, its sessions off it, and closed in the background. Every file is read before
    /// any is written: a sign-in that cannot be read whole leaves the home as it was. Returns the sign-in's id and the
    /// hand-over's number, under which what its server tells of the account is kept.
    pub(crate) async fn adopt_sign_in(self: &Arc<Self>, preset: &AgentPreset, staging: &AbsPath) -> Result<(u64, u64), String> {
        let home = self.home(preset);
        let sign_in_files = match &preset.distribution {
            Distribution::Registry { sign_in_files, .. } => sign_in_files.as_slice(),
            Distribution::Cli { .. } => &[],
        };
        let mut read = Vec::with_capacity(sign_in_files.len());
        for file in sign_in_files {
            let (from, to) = (AbsPath::new(staging.as_path().join(file)), AbsPath::new(home.join(file)));
            let (Some(from), Some(to)) = (from, to) else { return Err(format!("{file} has no absolute place")) };
            let text = self.parts.files.read(from).await.map_err(|error| format!("the sign-in's {file} was not read: {error}"))?;
            read.push((file, to, text));
        }
        for (file, to, text) in read {
            self.parts.files.replace(to, text).await.map_err(|error| format!("the sign-in's {file} was not kept: {error}"))?;
        }
        // Nothing started before learns of the account from here, a check that runs ends, and what was told of the
        // account left stands no longer.
        let sign_in = self.next_check.fetch_add(1, Ordering::Relaxed);
        let epoch = self.hand_over(preset, Some(sign_in)).await;
        // Its servers are out of use from here; each ends in the background, within the grace its input's end gives it.
        // A session opened from here starts a server on the new account.
        drop(self.retire_preset(&preset.id));
        self.warm_demanded_standby(preset);
        Ok((sign_in, epoch))
    }

    /// What a finished sign-in leaves to do: once what its server tells of the account is in, the CLI is looked at again,
    /// and the sign-in held only if it now opens a session that lists a model the preset runs.
    pub fn settle_login(self: &Arc<Self>, preset: &AgentPreset) -> Settle {
        let (agents, preset) = (self.clone(), preset.clone());
        Box::new(move |_| {
            Box::pin(async move {
                agents.sign_in_answered(&preset).await;
                match agents.look(&preset).await {
                    Some(ready @ Readiness::Ready { .. }) if !crate::upkeep::step_done(&preset, &ready) => {
                        Err(crate::agents::Refusal::NotReady(ready).message(&preset))
                    }
                    // The account the user signed in with is not the one the agent refused.
                    Some(Readiness::Ready { .. }) => {
                        agents.answered(&preset).await;
                        agents.warm_demanded_standby(&preset);
                        agents.account_left(&preset.id, AccountEvent::SignedIn);
                        Ok(true)
                    }
                    Some(Readiness::SignedOut { .. }) => Err(format!("{} still reports that it is signed out.", preset.label)),
                    Some(other) => Err(crate::agents::Refusal::NotReady(other).message(&preset)),
                    None => Ok(false),
                }
            })
        })
    }
}

/// The account service with the agents' sign-ins: a login begun for an agent's route provider is the agent's
/// own, registered with the flows every other sign-in uses; every other call is the account service's.
pub struct AgentLogins {
    pub inner: Arc<dyn DomainService>,
    pub agents: Arc<Agents>,
    /// The registry the wrapped account service reads, completes and cancels its flows in.
    pub flows: OAuthFlows,
    /// The account domain's op gates: a begin repeated with its `opId` answers the first one's flow.
    pub ops: OpScopes,
}

#[async_trait]
impl DomainService for AgentLogins {
    fn methods(&self) -> &'static [&'static str] {
        self.inner.methods()
    }

    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        let provider = req.params.get("providerId").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
        // Forgetting an agent's sign-in is the agent's own sign-out: Mixdog holds no credential of it to remove.
        if req.method.as_str() == FORGET
            && let Some(preset) = self.agents.preset_of_route(&provider)
        {
            let sign_out =
                || async { self.agents.sign_out(preset).await.map(|()| Value::Bool(true)).map_err(|message| Failure::error(message).into_core(DOMAIN)) };
            return self.ops.run(&req, None, sign_out, || async { Ok(Value::Bool(true)) }).await;
        }
        let Some(preset) = (req.method.as_str() == BEGIN).then(|| self.agents.preset_of_route(&provider)).flatten() else {
            return self.inner.call(req).await;
        };
        let begin = || async {
            if let Some(prior) = self.flows.supersede(&provider) {
                prior.released().await;
            }
            let session = self.agents.begin_login(preset).await.map_err(|message| Failure::error(message).into_core(DOMAIN))?;
            self.flows.register(&provider, session, self.agents.settle_login(preset)).map_err(|failure| failure.into_core(DOMAIN))
        };
        self.ops.run(&req, Some(("providerLogin", provider.clone())), begin, || async { Ok(Value::Null) }).await
    }

    fn notify(&self, method: Method, params: Value, from: ConnectionId) -> Admit {
        self.inner.notify(method, params, from)
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;

    use super::*;

    /// Independent POSIX `shlex.split(s, posix=True)` parser, matching Python's `webbrowser.get()`.
    fn shlex_split_posix(input: &str) -> Result<Vec<String>, &'static str> {
        let mut tokens = Vec::new();
        let mut current = String::new();
        let mut in_token = false;
        let mut chars = input.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                c if c.is_whitespace() => {
                    if in_token {
                        tokens.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                }
                '\'' => {
                    in_token = true;
                    let mut closed = false;
                    for next in chars.by_ref() {
                        if next == '\'' {
                            closed = true;
                            break;
                        }
                        current.push(next);
                    }
                    if !closed {
                        return Err("unterminated single quote");
                    }
                }
                '"' => {
                    in_token = true;
                    let mut closed = false;
                    while let Some(next) = chars.next() {
                        match next {
                            '"' => {
                                closed = true;
                                break;
                            }
                            '\\' => match chars.peek().copied() {
                                Some(escaped @ ('"' | '\\' | '$' | '`' | '\n')) => {
                                    let _ = chars.next();
                                    current.push(escaped);
                                }
                                _ => current.push('\\'),
                            },
                            other => current.push(other),
                        }
                    }
                    if !closed {
                        return Err("unterminated double quote");
                    }
                }
                '\\' => {
                    in_token = true;
                    match chars.next() {
                        Some(next) => current.push(next),
                        None => return Err("trailing backslash"),
                    }
                }
                other => {
                    in_token = true;
                    current.push(other);
                }
            }
        }
        if in_token {
            tokens.push(current);
        }
        Ok(tokens)
    }

    #[test]
    fn browser_helper_writes_marked_line_and_exits_zero() {
        let url = "https://accounts.google.com/o/oauth2/v2/auth?client_id=abc&state=st1";
        let mut buf = Vec::new();
        write_browser_url(Some(url), &mut buf);
        assert_eq!(String::from_utf8(buf).expect("utf8"), format!("{BROWSER_URL_MARKER}{url}\n"));

        let mut stripped = Vec::new();
        write_browser_url(Some("https://accounts.google.com/auth\r\nignored"), &mut stripped);
        assert_eq!(String::from_utf8(stripped).expect("utf8"), format!("{BROWSER_URL_MARKER}https://accounts.google.com/authignored\n"));

        let mut empty = Vec::new();
        write_browser_url(None, &mut empty);
        write_browser_url(Some("   "), &mut empty);
        assert!(empty.is_empty());

        assert_eq!(run_browser_helper(&[OsString::from(url)]), 0);
        assert_eq!(run_browser_helper(&[]), 0);
    }

    #[test]
    fn browser_env_parses_through_shlex_for_windows_paths_with_spaces_and_backslashes() {
        for (path, sep) in [
            (r"C:\Program Files\Mixdog App\resources\mixdogd.exe", ';'),
            (r"C:\Users\O'Brien\My Apps\mixdogd.exe", ';'),
            (r"C:\dir with  spaces\a\b\mixdogd.exe", ';'),
            ("/Applications/Mixdog App.app/Contents/MacOS/mixdogd", ':'),
            ("/home/o'brien/bin/mixdogd", ':'),
        ] {
            let value = browser_env_for(Path::new(path), sep).expect("expressible path");
            let entries: Vec<&str> = value.split(sep).collect();
            assert_eq!(entries.len(), 1, "os.pathsep split must leave one entry: {value}");
            assert!(entries[0].contains("%s"), "webbrowser requires %s for command-line mode: {value}");
            let argv = shlex_split_posix(entries[0]).expect("shlex parses quoted BROWSER");
            assert_eq!(argv, vec![path.to_owned(), BROWSER_HELPER_SUBCOMMAND.to_owned(), "%s".to_owned()]);
        }

        // Unexpressible paths return Err so the caller logs and falls back to a non-shell no-op BROWSER.
        assert_eq!(browser_env_for(Path::new(r"C:\bad;path\mixdogd.exe"), ';'), Err(BrowserFallbackReason::PathSeparator));
        assert_eq!(browser_env_for(Path::new("/tmp/bad:path/mixdogd"), ':'), Err(BrowserFallbackReason::PathSeparator));
        assert_eq!(browser_env_for(Path::new("C:\\bad\npath\\mixdogd.exe"), ';'), Err(BrowserFallbackReason::ControlChar));
        assert_eq!(browser_env_for(Path::new(""), ';'), Err(BrowserFallbackReason::EmptyPath));
    }

    #[test]
    fn browser_env_falls_back_to_non_shell_noop_when_path_unexpressible() {
        let forbidden_shells = ["cmd", "cmd.exe", "powershell", "powershell.exe", "pwsh", "sh", "bash"];

        // Expressible path uses Mixdog's own helper subcommand.
        let ok = browser_env_or_fallback(Ok(Path::new(r"C:\Program Files\Mixdog\mixdogd.exe")), ';', true, Some(r"C:\Windows"));
        assert!(ok.uses_helper);
        assert_eq!(ok.fallback_reason, None);
        assert!(uses_browser_helper(&ok.value));

        // Windows unexpressible cases (path separator, current_exe failure, non-UTF-8, control char, empty):
        // BROWSER is still set to a non-shell no-op executable that parses through os.pathsep + shlex.
        for (input, expected_reason) in [
            (Ok(Path::new(r"C:\bad;dir\mixdogd.exe")), BrowserFallbackReason::PathSeparator),
            (Err(BrowserFallbackReason::CurrentExeFailed), BrowserFallbackReason::CurrentExeFailed),
            (Err(BrowserFallbackReason::NonUtf8Path), BrowserFallbackReason::NonUtf8Path),
            (Ok(Path::new("C:\\bad\npath\\mixdogd.exe")), BrowserFallbackReason::ControlChar),
            (Ok(Path::new("")), BrowserFallbackReason::EmptyPath),
        ] {
            let env = browser_env_or_fallback(input, ';', true, Some(r"C:\Windows"));
            assert!(!env.uses_helper);
            assert_eq!(env.fallback_reason, Some(expected_reason));
            assert!(!uses_browser_helper(&env.value));
            let entries: Vec<&str> = env.value.split(';').collect();
            assert!(entries.len() >= 2, "expected qualified and PATH no-op entries: {}", env.value);
            for entry in entries {
                assert!(entry.contains("%s"), "entry must stay in command-line mode: {entry}");
                let argv = shlex_split_posix(entry).expect("fallback entry parses through shlex");
                let exe_name = Path::new(&argv[0]).file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
                assert!(!forbidden_shells.contains(&exe_name.as_str()), "fallback must not invoke a shell: {argv:?}");
            }
        }

        // Unexpressible SystemRoot on Windows still leaves clean PATH-based no-op entries.
        let bad_root = fallback_browser_env_for(true, Some(r"C:\Win;dows"));
        assert_eq!(bad_root, "systray.exe %s;doskey.exe /EXENAME=%s");

        // Unix unexpressible cases (colon in path, non-UTF-8, current_exe failure) prevent console browsers (lynx/w3m).
        for (input, expected_reason) in [
            (Ok(Path::new("/opt/bad:dir/mixdogd")), BrowserFallbackReason::PathSeparator),
            (Err(BrowserFallbackReason::CurrentExeFailed), BrowserFallbackReason::CurrentExeFailed),
            (Err(BrowserFallbackReason::NonUtf8Path), BrowserFallbackReason::NonUtf8Path),
        ] {
            let env = browser_env_or_fallback(input, ':', false, None);
            assert!(!env.uses_helper);
            assert_eq!(env.fallback_reason, Some(expected_reason));
            assert!(!uses_browser_helper(&env.value));
            let entries: Vec<&str> = env.value.split(':').collect();
            assert_eq!(entries, ["/usr/bin/true %s", "/bin/true %s", "true %s"]);
            for entry in entries {
                let argv = shlex_split_posix(entry).expect("unix fallback parses through shlex");
                assert_eq!(argv.last().map(String::as_str), Some("%s"));
            }
        }
    }

    #[test]
    fn auth_page_scanner_tightens_oauth_endpoint_marker_position_prompt_form_and_updates() {
        const PROMPT: &str = "Open the following link to authenticate the ACP server:";
        let v2_one = "https://accounts.google.com/o/oauth2/v2/auth?client_id=c&state=one";
        let v2_two = "https://accounts.google.com/o/oauth2/v2/auth?client_id=c&state=two";
        let v1_auth = "https://accounts.google.com/o/oauth2/auth?client_id=c&state=legacy";

        // 1. Both Google OAuth authorization endpoints are accepted; other accounts.google.com pages are rejected.
        assert!(is_google_accounts_url(v2_one));
        assert!(is_google_accounts_url(v1_auth));
        for rejected in [
            "https://accounts.google.com/",
            "https://accounts.google.com/signin/v2/identifier",
            "https://accounts.google.com/AccountChooser?continue=https://example.com",
            "https://accounts.google.com/o/oauth2/token",
            "https://accounts.google.com/o/oauth2/v2/auth/extra",
            "http://accounts.google.com/o/oauth2/v2/auth?state=x",
            "https://accounts.google.com:8443/o/oauth2/v2/auth?state=x",
            "https://user@accounts.google.com/o/oauth2/v2/auth?state=x",
            "https://accounts.google.com.evil.example/o/oauth2/v2/auth?state=x",
            "https://evil.example/o/oauth2/v2/auth?state=x",
        ] {
            assert!(!is_google_accounts_url(rejected), "must reject non-authorization URL: {rejected}");
        }

        // 2. Marker line and link line carrying the same URL emit once (no duplicate open), while a later different
        //    valid URL replaces the shown page.
        let mut scanner = AuthPageScanner::new(PROMPT.into());
        assert_eq!(scanner.feed(&format!("{BROWSER_URL_MARKER}{v2_one}")), Some((v2_one.to_owned(), AuthUrlSource::BrowserHelper)));
        assert_eq!(scanner.feed(&format!("{PROMPT} {v2_one}")), None);
        assert_eq!(scanner.feed(&format!("{PROMPT} {v2_two}")), Some((v2_two.to_owned(), AuthUrlSource::LinkLine)));
        assert_eq!(scanner.feed(&format!("{BROWSER_URL_MARKER}{v2_two}")), None);
        assert_eq!(scanner.feed(&format!("{BROWSER_URL_MARKER}{v1_auth}")), Some((v1_auth.to_owned(), AuthUrlSource::BrowserHelper)));

        // 3. Agent's two-line link prompt (URL on the line immediately after `link_line`, with optional ANSI styling).
        let mut scanner = AuthPageScanner::new(PROMPT.into());
        assert_eq!(scanner.feed(PROMPT), None);
        assert_eq!(scanner.feed(&format!("  \x1b[1m{v2_one}\x1b[0m")), Some((v2_one.to_owned(), AuthUrlSource::LinkLine)));

        // 4. Marker is recognized only at column 0; prompt is recognized only in the agent's prompt form.
        let mut scanner = AuthPageScanner::new(PROMPT.into());
        assert_eq!(scanner.feed(&format!(" {BROWSER_URL_MARKER}{v2_one}")), None);
        assert_eq!(scanner.feed(&format!("info: {BROWSER_URL_MARKER}{v2_one}")), None);
        assert_eq!(scanner.feed(&format!("{BROWSER_URL_MARKER}{v2_one} extra")), None);
        assert_eq!(scanner.feed(&format!("prefix {PROMPT} {v2_one}")), None);
        assert_eq!(scanner.feed(&format!("{PROMPT} note {v2_one}")), None);
        assert_eq!(scanner.feed(&format!("{PROMPT} {v2_one} trailing")), None);
        assert_eq!(scanner.feed(&format!("diagnostic info: {v2_one}")), None);
        assert_eq!(scanner.feed(&format!("{BROWSER_URL_MARKER}https://accounts.google.com/AccountChooser")), None);
        assert_eq!(scanner.feed(&format!("{PROMPT} https://accounts.google.com/signin/v2/identifier")), None);
        // Two-line prompt interrupted by non-standalone text resets expectation so a later bare URL is ignored.
        assert_eq!(scanner.feed(PROMPT), None);
        assert_eq!(scanner.feed(&format!("extra {v2_one}")), None);
        assert_eq!(scanner.feed(v2_one), None);
        // After ignored inputs, a valid marked line still succeeds.
        assert_eq!(scanner.feed(&format!("{BROWSER_URL_MARKER}{v2_two}")), Some((v2_two.to_owned(), AuthUrlSource::BrowserHelper)));
    }

    #[test]
    fn stage_log_lines_use_fixed_failure_categories_without_agent_text() {
        let (captured, _guard) = mixdog_rt::node_log::capture();
        let leaked_agent_stderr = Fault::Closed(
            "Traceback: {'refresh_token': 'ya29.py_secret', 'code': '4/0AXpy'} https://accounts.google.com/o/oauth2/v2/auth?state=st999".to_owned(),
        );
        let auth_category = LoginFailureCategory::from_authenticate_fault(&leaked_agent_stderr);
        assert_eq!(auth_category, LoginFailureCategory::AuthenticateProcessExited);
        assert_eq!(LoginFailureCategory::from_start_fault(&Fault::NotFound), LoginFailureCategory::ProgramNotFound);
        assert_eq!(
            LoginFailureCategory::from_initialize_fault(&Fault::Rpc(crate::connection::RpcError { code: -32000, message: "secret".into(), data: Value::Null })),
            LoginFailureCategory::InitializeRpcError
        );

        let started = format_login_started("antigravity", r"C:\bin\agy_acp_server.exe", "1.5.2", true);
        let init = format_login_initialize_answered("antigravity");
        let auth = format_login_authenticate_asked("antigravity", "oauth-personal");
        let shown = format_login_page_shown("antigravity", AuthUrlSource::BrowserHelper);
        let answered = format_login_answered("antigravity");
        let failed = format_login_failed("antigravity", auth_category);
        let cancelled = format_login_cancelled("antigravity");

        for line in [&started, &init, &auth, &shown, &answered, &failed, &cancelled] {
            mixdog_rt::node_stderr!("{line}");
        }

        let lines: Vec<String> = captured.lock().expect("lock").iter().map(|(_, _, line)| line.clone()).collect();
        assert_eq!(lines.len(), 7);
        assert!(
            lines[0].contains("stage=started")
                && lines[0].contains("agy_acp_server.exe")
                && lines[0].contains("version=1.5.2")
                && lines[0].contains("browser=helper")
        );
        assert_eq!(lines[1], "[acp.login] preset=antigravity stage=initialize_answered");
        assert_eq!(lines[2], "[acp.login] preset=antigravity stage=authenticate_asked method=oauth-personal");
        assert_eq!(lines[3], "[acp.login] preset=antigravity stage=page_shown source=browser-helper");
        assert_eq!(lines[4], "[acp.login] preset=antigravity stage=answered");
        assert_eq!(lines[5], "[acp.login] preset=antigravity stage=failed category=authenticate_process_exited");
        assert_eq!(lines[6], "[acp.login] preset=antigravity stage=cancelled");

        let fallback = format_login_started("antigravity", "agy_acp_server", "1.5.2", false);
        assert!(fallback.contains("browser=fallback-link-line"));

        for line in &lines {
            for secret in ["Traceback", "refresh_token", "ya29.py_secret", "4/0AXpy", "https://", "accounts.google.com", "st999"] {
                assert!(!line.contains(secret), "agent-authored text {secret:?} leaked in log line: {line}");
            }
        }
    }
}
